//! The dark openDJ-style shell rendered from the latest Session snapshot.

use autodj_protocol::{
    AnalysisStatus, ArmMode, BeatGridFeatures, Crate, Diagnostic, LibrarySnapshot, LibraryTrack,
    PROTOCOL_VERSION, QueueEndBehavior, SessionLiveEvent, SessionSnapshot, TrackFeatures,
    TransitionState, TransitionStatus, TransportState,
};
use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;

use rune::{
    Align, Color, Cursor, Cx, Drag, DragPayload, El, FontWidth, GridTrack, Live, PayloadHover,
    PayloadHoverPhase, Phase, Pixels, PointerEvent, ScrollPos, ScrollSpec, Spring, SurfaceFit,
    TextCase, TextStyle, Tx, canvas_with, col, el, memo, row, text, text_input,
};

use crate::model::{
    ConnectionState, CrateDrag, CrateDialog, LibraryDrag, LibrarySortColumn, LibraryView,
    LingeringCrossover, NoticeKey, QueueDrag, State, planned_length_minutes_to_seconds,
    transition_for_pair,
};
use crate::theme::Kit;
use crate::waveform::{
    CrossoverGeometry, WaveformPhrase, WaveformStyle, WaveformSummary, crossover_shape,
    crossover_version, phrases_from_features, waveform_shape,
};

const VU_METER_WIDTH: f32 = 56.0;
const VU_BAR_HEIGHT: f32 = 4.0;

const RAIL_WIDTH: f32 = 196.0;
const QUEUE_WIDTH: f32 = 380.0;
const QUEUE_ROW_HEIGHT: f32 = 61.0;
const RAIL_PADDING: f32 = 8.0;
const ANALYSIS_CARD_PADDING: f32 = 8.0;
const CROSSOVER_PANEL_HEIGHT: f32 = 134.0;
const CROSSOVER_CHIP_TOP: f32 = 55.0;
const CROSSOVER_OUTGOING_MARKER_TOP: f32 = 15.0 / 134.0;
const CROSSOVER_OUTGOING_MARKER_HEIGHT: f32 = 48.0 / 134.0;
const CROSSOVER_INCOMING_MARKER_TOP: f32 = 88.0 / 134.0;
const CROSSOVER_INCOMING_MARKER_HEIGHT: f32 = 44.0 / 134.0;

pub fn view(state: &State, cx: &mut Cx<State>) -> El {
    cx.zoom(state.ui_zoom);
    let k = Kit::dark();
    if let ConnectionState::Failed { code, message } = &state.connection {
        return error_screen(&k, code, message, state.snapshot.log_directory.as_deref());
    }
    let mut root = col()
        .key("app-shell")
        .w_full()
        .h_full()
        .fill(k.bg)
        .child(top_bar(&k, state))
        .child(waveform_area(&k, state))
        .child(deck_cards(&k, state))
        .child(transport_row(&k, state))
        .child(bottom_columns(&k, state));
    if let Some(diagnostics) = diagnostics_list(k, state) {
        root = root.child(diagnostics);
    }
    if state.crate_menu_open && !state.selected_tracks.is_empty() {
        root = root.child(crate_menu_overlay(&k, state));
    }
    if state.planned_length_menu_open {
        root = root.child(planned_length_menu_overlay(&k));
    }
    if let Some(dialog) = crate_dialog_overlay(&k, state) {
        root = root.child(dialog);
    }
    if state.planned_length_dialog_open {
        root = root.child(planned_length_dialog_overlay(&k, state));
    }
    if state.settings_open {
        root = root.child(settings_dialog_overlay(&k, state));
    }
    if state.stop_confirmation {
        root = root.child(stop_dialog_overlay(&k));
    }
    if state.close_confirmation {
        root = root.child(close_dialog_overlay(&k));
    }
    if state.order_queue_in_progress() {
        root = root.child(ordering_dialog_overlay(&k, state));
    }
    root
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
        .on_press(|state: &mut State| state.open_settings())
        .child(
            el().size(13.0, 13.0)
                .radius(7.0)
                .border(2.0, k.muted)
                .center()
                .child(el().size(4.0, 4.0).radius(2.0).fill(k.muted)),
        );

    let gain = state.snapshot.master_gain.clamp(0.0, 1.0);
    let gain_fill = el()
        .w(88.0 * gain as f32)
        .h(4.0)
        .radius(2.0)
        .fill(k.accent);
    let gain_slider = col()
        .key("master-gain-slider")
        .role("slider")
        .label("Master gain")
        .w(88.0)
        .h(18.0)
        .justify_center()
        .on_drag(|state: &mut State, drag: &mut Drag, _tx: &mut Tx| {
            if drag.w <= 0.0 {
                return;
            }
            let target = (drag.x / drag.w).clamp(0.0, 1.0);
            match drag.phase {
                Phase::Down => {
                    drag.data = target;
                    state.set_master_gain(target as f64);
                }
                Phase::Move => {
                    if (target - drag.data).abs() >= 0.01 {
                        drag.data = target;
                        state.set_master_gain(target as f64);
                    }
                }
                Phase::Up => {}
            }
        })
        .child(
            el().w(88.0)
                .h(4.0)
                .radius(2.0)
                .fill(k.track)
                .child(gain_fill),
        )
        .child(
            el().key("master-gain-thumb")
                .absolute((88.0 - 9.0) * gain as f32, 2.0)
                .size(9.0, 14.0)
                .radius(2.0)
                .fill(k.accent_strong)
                .border(1.0, k.accent)
                .a11y_hidden(),
        );
    let master = row()
        .key("master-controls")
        .label("Master controls")
        .gap(8.0)
        .items_center()
        .child(section(k, "Master"))
        .child(gain_slider)
        .child(
            row().w(34.0).justify_end().child(
                text(format!("{:.0}%", gain * 100.0))
                    .key("master-gain-value")
                    .font(k.numeric_small())
                    .color(k.text_soft),
            ),
        )
        .child(vu_meter(k, state.live.as_ref()));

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
                .child(master),
        )
}

fn vu_meter(k: Kit, live: Option<&SessionLiveEvent>) -> El {
    let level = |value: f64| {
        if value.is_finite() {
            value.clamp(0.0, 1.0)
        } else {
            0.0
        }
    };
    let left = live.map_or(0.0, |live| level(live.master_left));
    let right = live.map_or(0.0, |live| level(live.master_right));
    let channel = |name: &'static str, key_prefix: &'static str, level: f64| {
        let fill = el()
            .key(format!("{key_prefix}-fill"))
            .h(VU_BAR_HEIGHT)
            .clip_x()
            .animated_width(level as f32 * VU_METER_WIDTH, Spring::new(0.18, 0.0))
            .child(
                el().w(VU_METER_WIDTH)
                    .h(VU_BAR_HEIGHT)
                    .fill(k.green)
                    .linear_gradient(
                        std::f32::consts::FRAC_PI_2,
                        [
                            (0.0, k.green),
                            (0.64, k.green),
                            (0.70, k.amber),
                            (0.86, k.amber),
                            (0.92, k.red),
                            (1.0, k.red),
                        ],
                    ),
            );
        let bar = el()
            .key(format!("{key_prefix}-bar"))
            .w(VU_METER_WIDTH)
            .h(VU_BAR_HEIGHT)
            .radius(VU_BAR_HEIGHT * 0.5)
            .fill(k.track)
            .clip_rounded(VU_BAR_HEIGHT * 0.5)
            .child(fill);
        row()
            .gap(5.0)
            .items_center()
            .child(
                text(name)
                    .w(6.0)
                    .font(TextStyle::new(8.0, 600.0))
                    .color(k.dim),
            )
            .child(bar)
    };
    col()
        .key("master-vu")
        .label("Master stereo level")
        .gap(4.0)
        .items_end()
        .child(channel("L", "master-vu-left", left))
        .child(channel("R", "master-vu-right", right))
}

fn waveform_area(k: &Kit, state: &State) -> El {
    let k = *k;
    let mut area = col()
        .key("waveform-area")
        .role("region")
        .label("Waveform area")
        .w_full()
        .px(14.0)
        .pt(10.0)
        .pb(2.0)
        .gap(6.0);
    if let Some(linger) = state.lingering_crossover.as_ref() {
        let preview = lingering_preview(linger);
        if linger.blend_started.is_some() {
            let progress = linger.blend_progress.clamp(0.0, 1.0);
            let old = crossover_preview(&k, state, &preview, true);
            let new = waveform_scene(&k, state);
            area = area.child(
                el().key("waveform-blend")
                    .w_full()
                    .h(CROSSOVER_PANEL_HEIGHT)
                    .child(
                        old.opacity(1.0 - progress)
                            .absolute(0.0, 0.0)
                            .w_full()
                            .h(CROSSOVER_PANEL_HEIGHT),
                    )
                    .child(
                        new.opacity(progress)
                            .absolute(0.0, 0.0)
                            .w_full()
                            .h(CROSSOVER_PANEL_HEIGHT),
                    ),
            );
        } else {
            area = area.child(crossover_preview(&k, state, &preview, false));
        }
    } else {
        area = area.child(waveform_scene(&k, state));
    }
    area
}

fn slot_is_current(
    snapshot: &SessionSnapshot,
    slot_index: usize,
    track_id: Option<usize>,
) -> bool {
    match snapshot.current_track_id {
        Some(current) if snapshot.next_track_id == Some(current) => slot_index == 0,
        Some(current) => track_id == Some(current),
        None => slot_index == 0,
    }
}

fn waveform_scene(k: &Kit, state: &State) -> El {
    let snapshot = &state.snapshot;
    if let Some(preview) = crossover_preview_context(state) {
        crossover_preview(k, state, &preview, false)
    } else {
        let mut lanes = col().w_full().h(CROSSOVER_PANEL_HEIGHT).gap(6.0);
        for (slot_index, track_id) in state.deck_slots().into_iter().enumerate() {
            let is_current = slot_is_current(snapshot, slot_index, track_id);
            lanes = lanes.child(waveform_strip(
                k,
                state,
                if is_current {
                    "waveform-current"
                } else {
                    "waveform-next"
                },
                if is_current { "Current" } else { "Next" },
                track_id,
                is_current,
            ));
        }
        lanes
    }
}

fn lingering_preview(linger: &LingeringCrossover) -> CrossoverPreview<'_> {
    CrossoverPreview {
        transition: &linger.transition,
        outgoing_id: linger.outgoing_id,
        incoming_id: linger.incoming_id,
        outgoing: &linger.outgoing,
        incoming: &linger.incoming,
        geometry: linger.geometry,
        outgoing_on_top: linger.outgoing_slot == 0,
        playhead: Some(linger.playhead_u),
    }
}

struct CrossoverPreview<'a> {
    transition: &'a TransitionStatus,
    outgoing_id: usize,
    incoming_id: usize,
    outgoing: &'a TrackFeatures,
    incoming: &'a TrackFeatures,
    geometry: CrossoverGeometry,
    outgoing_on_top: bool,
    playhead: Option<f64>,
}

fn transition_marker_colors(k: Kit, fade: bool) -> (Color, Color) {
    if fade {
        (k.amber, k.amber)
    } else {
        (k.accent_strong, k.teal)
    }
}

fn crossover_preview_context(state: &State) -> Option<CrossoverPreview<'_>> {
    let snapshot = &state.snapshot;
    if snapshot.playback_state != TransportState::Playing {
        return None;
    }
    let transition = transition_for_pair(snapshot)?;
    let outgoing_id = snapshot.current_track_id?;
    let incoming_id = snapshot.next_track_id?;
    let outgoing = find_track(snapshot, outgoing_id)?;
    let incoming = find_track(snapshot, incoming_id)?;
    let geometry = CrossoverGeometry::from_transition(
        outgoing.bpm,
        outgoing.beat_grid.beats_per_bar,
        incoming.bpm,
        transition.mode,
        transition.mix_point,
        transition.mix_end,
        transition.in_point,
    );
    Some(CrossoverPreview {
        transition,
        outgoing_id,
        incoming_id,
        outgoing,
        incoming,
        geometry,
        outgoing_on_top: state.slot_of(outgoing_id).unwrap_or(0) == 0,
        playhead: state.live.as_ref().map(|live| live.position),
    })
}

fn crossover_preview(
    k: &Kit,
    state: &State,
    preview: &CrossoverPreview<'_>,
    alt_keys: bool,
) -> El {
    let k = *k;
    let key = |name: &str| {
        if alt_keys {
            format!("prev-{name}")
        } else {
            name.to_string()
        }
    };
    let transition = preview.transition;
    let fade = transition.mode == ArmMode::DefaultFade;
    let geometry = preview.geometry;
    let outgoing_on_top = preview.outgoing_on_top;
    let outgoing_phrases = Arc::new(phrases_from_features(&preview.outgoing.phrases));
    let incoming_phrases = Arc::new(phrases_from_features(&preview.incoming.phrases));
    let outgoing_summary = state.waveform(preview.outgoing_id);
    let incoming_summary = state.waveform(preview.incoming_id);
    let outgoing_grid = preview.outgoing.beat_grid.clone();
    let incoming_grid = preview.incoming.beat_grid.clone();
    let version = crossover_version(
        outgoing_summary,
        &outgoing_phrases,
        Some(&outgoing_grid),
        preview.outgoing.duration,
        incoming_summary,
        &incoming_phrases,
        Some(&incoming_grid),
        preview.incoming.duration,
        outgoing_on_top,
        geometry,
    );

    let mut panel = el()
        .key(key("waveform-crossover"))
        .h(CROSSOVER_PANEL_HEIGHT)
        .w_full()
        .radius(3.0)
        .clip_rounded(3.0)
        .fill(k.strip)
        .border(1.0, k.strip_border);

    if outgoing_summary.is_some() || incoming_summary.is_some() {
        let out_bins = outgoing_summary
            .map(|summary| summary.bins.clone())
            .unwrap_or_default();
        let in_bins = incoming_summary
            .map(|summary| summary.bins.clone())
            .unwrap_or_default();
        let out_phrases = Arc::clone(&outgoing_phrases);
        let in_phrases = Arc::clone(&incoming_phrases);
        let out_duration = preview.outgoing.duration;
        let in_duration = preview.incoming.duration;
        let out_grid = outgoing_grid.clone();
        let in_grid = incoming_grid.clone();
        let canvas = memo(key("waveform-crossover-waveform"), version, move || {
            let out_bins = out_bins.clone();
            let in_bins = in_bins.clone();
            let out_phrases = out_phrases.clone();
            let in_phrases = in_phrases.clone();
            let out_grid = out_grid.clone();
            let in_grid = in_grid.clone();
            el().w_full()
                .h_full()
                .label("Crossover waveform summary")
                .child(
                    canvas_with(move |size, _scale| {
                        crossover_shape(
                            &out_bins,
                            &out_phrases,
                            Some(&out_grid),
                            out_duration,
                            &in_bins,
                            &in_phrases,
                            Some(&in_grid),
                            in_duration,
                            outgoing_on_top,
                            geometry,
                            size,
                        )
                    })
                    .w_full()
                    .h_full(),
                )
        });
        panel = panel.child(canvas);
    }

    if outgoing_summary.is_some() || incoming_summary.is_some() {
        let (out_label_y, in_label_y) = if outgoing_on_top {
            (16.0, 89.0)
        } else {
            (89.0, 16.0)
        };
        for label in crossover_phrase_labels(
            &key("waveform-outgoing-phrase"),
            &outgoing_phrases,
            preview.outgoing.duration,
            0.0,
            1.0,
            geometry,
            out_label_y,
        ) {
            panel = panel.child(label);
        }
        for label in crossover_phrase_labels(
            &key("waveform-incoming-phrase"),
            &incoming_phrases,
            preview.incoming.duration,
            geometry.shift,
            geometry.incoming_scale,
            geometry,
            in_label_y,
        ) {
            panel = panel.child(label);
        }
    }

    if outgoing_summary.is_none() {
        let (top, height) = if outgoing_on_top {
            (15.0, 48.0)
        } else {
            (88.0, 44.0)
        };
        panel = panel.child(
            waveform_pending(k, key("waveform-outgoing-pending"), height).absolute(0.0, top),
        );
    }
    if incoming_summary.is_none() {
        let (top, height) = if outgoing_on_top {
            (88.0, 44.0)
        } else {
            (15.0, 48.0)
        };
        panel = panel.child(
            waveform_pending(k, key("waveform-incoming-pending"), height).absolute(0.0, top),
        );
    }

    let shade = if fade { k.amber } else { k.accent };
    let x0 = geometry.x_frac(transition.mix_point);
    let x1 = geometry.x_frac(transition.mix_end);
    panel = panel.child(
        el().key(key("waveform-overlap-column"))
            .absolute_frac(x0, 0.0)
            .w_frac((x1 - x0).max(0.001))
            .h_full()
            .fill(shade.alpha(0.085))
            .a11y_hidden(),
    );

    let (out_top, out_height, in_top, in_height) = if outgoing_on_top {
        (
            CROSSOVER_OUTGOING_MARKER_TOP,
            CROSSOVER_OUTGOING_MARKER_HEIGHT,
            CROSSOVER_INCOMING_MARKER_TOP,
            CROSSOVER_INCOMING_MARKER_HEIGHT,
        )
    } else {
        (
            CROSSOVER_INCOMING_MARKER_TOP,
            CROSSOVER_INCOMING_MARKER_HEIGHT,
            CROSSOVER_OUTGOING_MARKER_TOP,
            CROSSOVER_OUTGOING_MARKER_HEIGHT,
        )
    };
    let (first_marker, second_marker) = transition_marker_colors(k, fade);
    for (marker_key, u, top, height, color) in [
        (
            "waveform-outgoing-mix-point",
            transition.mix_point,
            out_top,
            out_height,
            first_marker,
        ),
        (
            "waveform-outgoing-mix-end",
            transition.mix_end,
            out_top,
            out_height,
            second_marker,
        ),
        (
            "waveform-incoming-mix-in",
            geometry.incoming_u(transition.in_point),
            in_top,
            in_height,
            first_marker,
        ),
        (
            "waveform-incoming-overlap-end",
            geometry.mix_end,
            in_top,
            in_height,
            second_marker,
        ),
    ] {
        panel = panel.child(
            el().key(key(marker_key))
                .absolute_frac(geometry.x_frac(u), top)
                .w(1.5)
                .h_frac(height)
                .fill(color)
                .a11y_hidden(),
        );
    }

    if let Some(position) = preview.playhead
        && position.is_finite()
        && position >= geometry.u0
        && position <= geometry.u1
    {
        panel = panel.child(
            el().key(key("waveform-crossover-playhead"))
                .absolute_frac(geometry.x_frac(position), 0.0)
                .w(1.5)
                .h_full()
                .fill(Color::srgb(0xffffff))
                .a11y_hidden(),
        );
    }

    panel = panel
        .child(crossover_lane_header(
            k,
            if alt_keys {
                "prev-waveform-outgoing"
            } else {
                "waveform-outgoing"
            },
            "Outgoing",
            true,
            if outgoing_on_top { 0.0 } else { 73.0 },
            preview.outgoing_id,
            preview.outgoing,
            crossover_lane_summary(transition, fade, true),
        ))
        .child(crossover_lane_header(
            k,
            if alt_keys {
                "prev-waveform-incoming"
            } else {
                "waveform-incoming"
            },
            "Incoming",
            false,
            if outgoing_on_top { 73.0 } else { 0.0 },
            preview.incoming_id,
            preview.incoming,
            crossover_lane_summary(transition, fade, false),
        ));

    let chip_text = crossover_chip_text(preview, geometry, fade);
    panel.child(
        row()
            .absolute(0.0, CROSSOVER_CHIP_TOP)
            .w_full()
            .justify_center()
            .child(crossover_chip(k, chip_text, fade, key("waveform-overlap-chip"))),
    )
}

fn crossover_lane_header(
    k: Kit,
    key_prefix: &str,
    tag: &str,
    outgoing: bool,
    top: f32,
    track_id: usize,
    features: &TrackFeatures,
    summary: String,
) -> El {
    let badge_el = if outgoing {
        badge(tag, k.accent, k.current_badge_fg, k.accent)
    } else {
        badge(tag, k.panel_deep, k.muted, k.border)
    };
    row()
        .key(format!("{key_prefix}-header"))
        .pin(Some(8.0), Some(top), Some(8.0), None)
        .h(15.0)
        .items_center()
        .justify_between()
        .gap(8.0)
        .child(
            row().items_center().gap(6.0).child(badge_el).child(
                text(track_label(track_id, features))
                    .key(format!("{key_prefix}-title"))
                    .font(TextStyle::new(10.5, 500.0))
                    .color(k.text_soft)
                    .truncate(),
            ),
        )
        .child(
            text(summary)
                .key(format!("{key_prefix}-summary"))
                .font(k.tiny())
                .color(k.muted),
        )
}

fn crossover_lane_summary(transition: &TransitionStatus, fade: bool, outgoing: bool) -> String {
    let (first_label, second_label, first, second) = if outgoing {
        let labels = if fade {
            ("Fade out", "Fade end")
        } else {
            ("Mix out", "Mix end")
        };
        (
            labels.0,
            labels.1,
            transition.mix_point,
            transition.mix_end,
        )
    } else {
        let labels = if fade {
            ("Fade in", "Overlap ends")
        } else {
            ("Mix in", "Overlap ends")
        };
        (
            labels.0,
            labels.1,
            transition.in_point,
            transition.in_end,
        )
    };
    format!(
        "{first_label} {} · {second_label} {}",
        format_time(first),
        format_time(second)
    )
}

fn crossover_chip_text(
    preview: &CrossoverPreview<'_>,
    geometry: CrossoverGeometry,
    fade: bool,
) -> String {
    let overlap = (preview.transition.mix_end - preview.transition.mix_point).max(0.0);
    if fade {
        format!("Default fade · {}", format_time(overlap))
    } else {
        let bars = geometry.overlap_bars(
            preview.outgoing.bpm,
            preview.outgoing.beat_grid.beats_per_bar,
        );
        format!("Overlap · {bars} bars · {}", format_time(overlap))
    }
}

fn crossover_chip(k: Kit, label: String, fade: bool, key: String) -> El {
    let (color, _) = transition_marker_colors(k, fade);
    let border = if fade {
        k.amber.alpha(0.42)
    } else {
        k.accent.alpha(0.38)
    };
    row()
        .key(key)
        .role("status")
        .label(label.clone())
        .h(18.0)
        .px(9.0)
        .items_center()
        .radius(9.0)
        .fill(if fade {
            Color::srgb(0x17130d)
        } else {
            Color::srgb(0x101014)
        })
        .border(1.0, border)
        .child(
            text(label)
                .font(TextStyle::new(9.0, 700.0).tracking(0.45))
                .color(color),
        )
}

fn waveform_strip(
    k: &Kit,
    state: &State,
    key: &str,
    tag: &str,
    track_id: Option<usize>,
    is_current: bool,
) -> El {
    let k = *k;
    let snapshot = &state.snapshot;
    let track = track_id.and_then(|id| find_track(snapshot, id));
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

    let body = if let Some(features) = track {
        let wave = match track_id.and_then(|id| state.waveform(id)) {
            Some(summary) => waveform_panel(
                k,
                key,
                32.0,
                WaveformStyle::ThreeBand,
                summary,
                features,
                is_current,
                snapshot,
                if is_current {
                    state.live.as_ref().map(|live| live.position)
                } else {
                    None
                },
            ),
            None => waveform_pending(k, format!("{key}-pending"), 32.0),
        };
        col()
            .w_full()
            .h_full()
            .justify_between()
            .px(8.0)
            .py(6.0)
            .child(overlay)
            .child(wave)
    } else {
        el()
            .w_full()
            .h_full()
            .center()
            .child(
                el()
                    .pin(Some(8.0), Some(6.0), Some(8.0), None)
                    .child(overlay),
            )
            .child(
                text(format!("{tag} track waveform"))
                    .font(k.small())
                    .color(k.dim),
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

struct WaveMarker {
    suffix: &'static str,
    seconds: f64,
    color: Color,
}

fn wave_markers(k: Kit, is_current: bool, snapshot: &SessionSnapshot) -> Vec<WaveMarker> {
    let Some(transition) = transition_for_pair(snapshot) else {
        return Vec::new();
    };
    let fade = transition.mode == ArmMode::DefaultFade;
    let (first, second) = transition_marker_colors(k, fade);
    if is_current {
        vec![
            WaveMarker {
                suffix: "mix-point",
                seconds: transition.mix_point,
                color: first,
            },
            WaveMarker {
                suffix: "mix-end",
                seconds: transition.mix_end,
                color: second,
            },
        ]
    } else {
        vec![
            WaveMarker {
                suffix: "mix-in",
                seconds: transition.in_point,
                color: first,
            },
            WaveMarker {
                suffix: "overlap-end",
                seconds: transition.in_end,
                color: second,
            },
        ]
    }
}

fn wave_window(k: Kit, is_current: bool, snapshot: &SessionSnapshot) -> Option<(f64, f64, Color)> {
    let transition = transition_for_pair(snapshot)?;
    if transition.mode != ArmMode::DefaultFade {
        return None;
    }
    let (from, to) = if is_current {
        (transition.mix_point, transition.mix_end)
    } else {
        (transition.in_point, transition.in_end)
    };
    Some((from, to, k.amber))
}

/// Incoming track position on its own timeline: parked at Mix in while armed,
/// then advancing across the Mix in → overlap end window as the outgoing
/// playback position crosses Mix point → Mix end.
fn incoming_playhead_seconds(
    snapshot: &SessionSnapshot,
    live: Option<&SessionLiveEvent>,
) -> Option<f64> {
    let transition = transition_for_pair(snapshot)?;
    if !(transition.in_point.is_finite() && transition.in_end.is_finite()) {
        return None;
    }
    let progress = match transition.state {
        TransitionState::Armed => 0.0,
        TransitionState::InProgress => {
            let span = transition.mix_end - transition.mix_point;
            let from_live = live
                .map(|live| live.position)
                .filter(|position| {
                    position.is_finite()
                        && span.is_finite()
                        && span > 0.0
                        && *position >= transition.mix_point
                        && *position <= transition.mix_end
                })
                .map(|position| ((position - transition.mix_point) / span).clamp(0.0, 1.0));
            from_live.unwrap_or_else(|| transition.progress.clamp(0.0, 1.0))
        }
    };
    Some(transition.in_point + progress * (transition.in_end - transition.in_point))
}

fn timeline_fraction(seconds: f64, duration: f64) -> Option<f32> {
    if seconds.is_finite() && duration.is_finite() && duration > 0.0 {
        Some(((seconds / duration).clamp(0.0, 1.0)) as f32)
    } else {
        None
    }
}

fn wave_overlays(
    k: Kit,
    key_prefix: &str,
    duration: f64,
    is_current: bool,
    snapshot: &SessionSnapshot,
    playhead_seconds: Option<f64>,
) -> Vec<El> {
    let mut overlays = Vec::new();
    if let Some((from, to, color)) = wave_window(k, is_current, snapshot)
        && let (Some(start), Some(end)) = (
            timeline_fraction(from, duration),
            timeline_fraction(to, duration),
        )
        && end > start
    {
        overlays.push(
            el().key(format!("{key_prefix}-mix-window"))
                .absolute_frac(start, 0.0)
                .w_frac((end - start).max(0.001))
                .h_full()
                .fill(Color { a: 0.13, ..color })
                .a11y_hidden(),
        );
    }
    for marker in wave_markers(k, is_current, snapshot) {
        if let Some(frac) = timeline_fraction(marker.seconds, duration) {
            overlays.push(
                el().key(format!("{key_prefix}-{}", marker.suffix))
                    .absolute_frac(frac, 0.0)
                    .w(1.5)
                    .h_full()
                    .fill(marker.color)
                    .a11y_hidden(),
            );
        }
    }
    if let Some(seconds) = playhead_seconds
        && let Some(frac) = timeline_fraction(seconds, duration)
    {
        overlays.push(
            el().key(format!("{key_prefix}-playhead"))
                .absolute_frac(frac, 0.0)
                .w(1.5)
                .h_full()
                .fill(Color::srgb(0xffffff))
                .a11y_hidden(),
        );
    }
    overlays
}

fn crossover_phrase_labels(
    key_prefix: &str,
    phrases: &[WaveformPhrase],
    duration: f64,
    shift: f64,
    scale: f64,
    geometry: CrossoverGeometry,
    top: f32,
) -> Vec<El> {
    if !(duration.is_finite() && duration > 0.0) {
        return Vec::new();
    }
    phrases
        .iter()
        .enumerate()
        .filter_map(|(index, phrase)| {
            let start = (scale * phrase.start + shift).max(geometry.u0);
            let end = (scale * phrase.end + shift).min(geometry.u1);
            if end <= start {
                return None;
            }
            let width = ((end - start) / geometry.span()) as f32;
            if width < 0.025 || phrase.kind.is_empty() {
                return None;
            }
            let luminance = 0.2126 * phrase.color.r
                + 0.7152 * phrase.color.g
                + 0.0722 * phrase.color.b;
            let ink = if luminance > 0.35 {
                Color::srgb(0x14121c)
            } else {
                Color::srgb(0xf4f2ff)
            };
            Some(
                row()
                    .key(format!("{key_prefix}-{index}"))
                    .absolute_frac(geometry.x_frac(start), top / CROSSOVER_PANEL_HEIGHT)
                    .max_w_frac(width)
                    .h(12.0)
                    .px(3.0)
                    .items_center()
                    .radius(2.0)
                    .clip_x()
                    .fill(phrase.color.alpha(0.90))
                    .child(
                        text(phrase.kind.clone())
                            .font(TextStyle::new(8.5, 600.0))
                            .color(ink)
                            .truncate(),
                    ),
            )
        })
        .collect()
}

fn waveform_layer_canvas(
    key: String,
    summary: &WaveformSummary,
    phrases: Arc<Vec<WaveformPhrase>>,
    grid: BeatGridFeatures,
    duration: f64,
    style: WaveformStyle,
) -> El {
    let bins = summary.bins.clone();
    let version = summary.version_for(&phrases, Some(&grid), duration, style);
    memo(key, version, move || {
        let bins = bins;
        let phrases = phrases;
        let grid = grid;
        el().w_full()
            .h_full()
            .label("Waveform summary")
            .child(
                canvas_with(move |size, _scale| {
                    waveform_shape(&bins, &phrases, Some(&grid), duration, size, style)
                })
                .w_full()
                .h_full(),
            )
    })
}

fn phrase_label_overlays(
    key_prefix: &str,
    phrases: &[WaveformPhrase],
    duration: f64,
) -> Vec<El> {
    if !(duration.is_finite() && duration > 0.0) {
        return Vec::new();
    }
    phrases
        .iter()
        .enumerate()
        .filter_map(|(index, phrase)| {
            let start = (phrase.start / duration).clamp(0.0, 1.0) as f32;
            let end = (phrase.end / duration).clamp(0.0, 1.0) as f32;
            let width = end - start;
            if width < 0.02 || phrase.kind.is_empty() {
                return None;
            }
            let luminance = 0.2126 * phrase.color.r
                + 0.7152 * phrase.color.g
                + 0.0722 * phrase.color.b;
            let ink = if luminance > 0.35 {
                Color::srgb(0x14121c)
            } else {
                Color::srgb(0xf4f2ff)
            };
            Some(
                row()
                    .key(format!("{key_prefix}-phrase-{index}"))
                    .absolute_frac(start, 0.0)
                    .max_w_frac(width)
                    .h(12.0)
                    .px(3.0)
                    .items_center()
                    .radius(2.0)
                    .clip_x()
                    .fill(phrase.color.alpha(0.90))
                    .child(
                        text(phrase.kind.clone())
                            .font(TextStyle::new(8.5, 600.0))
                            .color(ink)
                            .truncate(),
                    ),
            )
        })
        .collect()
}

fn waveform_panel(
    k: Kit,
    key_prefix: &str,
    height: f32,
    style: WaveformStyle,
    summary: &WaveformSummary,
    features: &TrackFeatures,
    is_current: bool,
    snapshot: &SessionSnapshot,
    playhead: Option<f64>,
) -> El {
    let duration = features.duration;
    let phrases = Arc::new(phrases_from_features(&features.phrases));
    let mut panel = el().key(format!("{key_prefix}-wave"))
        .w_full()
        .h(height)
        .radius(2.0)
        .clip_rounded(2.0)
        .fill(k.strip)
        .child(waveform_layer_canvas(
            format!("{key_prefix}-waveform"),
            summary,
            Arc::clone(&phrases),
            features.beat_grid.clone(),
            duration,
            style,
        ));
    if style == WaveformStyle::ThreeBand {
        for label in phrase_label_overlays(key_prefix, &phrases, duration) {
            panel = panel.child(label);
        }
    }
    for overlay in wave_overlays(k, key_prefix, duration, is_current, snapshot, playhead) {
        panel = panel.child(overlay);
    }
    panel
}

fn deck_cards(k: &Kit, state: &State) -> El {
    let k = *k;
    let snapshot = &state.snapshot;
    let mut cards = el()
        .key("deck-cards")
        .w_full()
        .px(14.0)
        .pt(4.0)
        .pb(4.0)
        .grid_columns(&[GridTrack::new(0.0, 1.0), GridTrack::new(0.0, 1.0)])
        .gaps(0.0, 8.0);
    for (slot_index, track_id) in state.deck_slots().into_iter().enumerate() {
        let is_current = slot_is_current(snapshot, slot_index, track_id);
        let playhead = if is_current {
            state.live.as_ref().map(|live| live.position)
        } else {
            incoming_playhead_seconds(snapshot, state.live.as_ref())
        };
        cards = cards.child(deck_card(
            &k,
            if slot_index == 0 {
                "deck-left"
            } else {
                "deck-right"
            },
            if is_current { "Current" } else { "Next" },
            is_current,
            track_id,
            snapshot,
            if is_current { state.live.as_ref() } else { None },
            playhead,
            track_id
                .and_then(|id| state.art.get(&id))
                .and_then(|art| art.as_ref()),
            track_id.and_then(|id| state.waveform(id)),
        ));
    }
    cards
}

fn deck_card(
    k: &Kit,
    key: &str,
    tag: &str,
    is_current: bool,
    track_id: Option<usize>,
    snapshot: &SessionSnapshot,
    live: Option<&SessionLiveEvent>,
    playhead: Option<f64>,
    art_image: Option<&Pixels>,
    waveform: Option<&WaveformSummary>,
) -> El {
    let k = *k;
    let track = track_id.and_then(|id| find_track(snapshot, id));
    let art_content = match art_image {
        Some(pixels) => el()
            .key(format!("{key}-art-image"))
            .size(84.0, 84.0)
            .radius(3.0)
            .pixels_fit(pixels, SurfaceFit::Fill),
        None => el()
            .key(format!("{key}-art-placeholder"))
            .size(84.0, 84.0)
            .center()
            .child(note_placeholder(k)),
    };
    let art = el()
        .key(format!("{key}-art"))
        .size(84.0, 84.0)
        .radius(3.0)
        .fill(k.panel_deep)
        .border(1.0, k.border_soft)
        .center()
        .child(art_content);
    let tag_badge = if is_current {
        badge(tag, k.accent_soft, k.accent, k.accent_line)
    } else {
        badge(tag, k.panel_3, k.muted, k.border)
    }
    .key(format!("{key}-badge"));
    let title_text = track_title(track_id, track, is_current);
    let time_text = match track {
        Some(features) if is_current => match live {
            Some(live) if live.position.is_finite() => {
                format_remaining(features.duration - live.position)
            }
            _ => format_time(features.duration),
        },
        Some(features) => match transition_for_pair(snapshot)
            .filter(|transition| transition.in_point.is_finite())
        {
            Some(transition) => format_remaining(features.duration - transition.in_point),
            None => format_time(features.duration),
        },
        None => "—".to_string(),
    };
    let head = row()
        .w_full()
        .items_center()
        .gap(8.0)
        .child(tag_badge)
        .child(
            text(title_text)
                .key(format!("{key}-title"))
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
        Some(features) => track_facts(k, key, features),
        None if is_current => el(),
        None => text("Waiting for queue")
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

    let wave = if let Some(features) = track {
        match waveform {
            Some(summary) => waveform_panel(
                k,
                key,
                34.0,
                WaveformStyle::ThreeBandHalf,
                summary,
                features,
                is_current,
                snapshot,
                playhead,
            ),
            None => waveform_pending(k, format!("{key}-pending"), 34.0),
        }
    } else {
        el()
            .key(format!("{key}-empty-wave"))
            .h(34.0)
            .w_full()
            .radius(2.0)
            .fill(k.strip)
            .center()
            .child(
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
        .py(9.0)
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

fn transport_row(k: &Kit, state: &State) -> El {
    let k = *k;
    let snapshot = &state.snapshot;
    let is_playing = snapshot.playback_state == TransportState::Playing;
    let is_paused = snapshot.playback_state == TransportState::Paused;
    let active = is_playing || is_paused;

    let pause_label = if is_paused { "Resume" } else { "Pause" };
    let mut pause = button_placeholder(k, "transport-pause", pause_label, false, false, active);
    if active {
        pause = pause.on_press(|state: &mut State| state.toggle_pause_resume());
    }
    let start_stop_label = if active { "Stop Automix" } else { "Start Automix" };
    let gate_warning = state.start_gating_warning();
    let start_enabled = active || gate_warning.is_none();
    let mut start_stop = button_placeholder(
        k,
        "transport-start-stop",
        start_stop_label,
        !active,
        active,
        start_enabled,
    )
    .min_w(124.0);
    if let Some(warning) = &gate_warning {
        start_stop = start_stop.description(warning.clone());
    }
    if active {
        start_stop = start_stop.on_press(|state: &mut State| state.request_stop());
    } else if start_enabled {
        start_stop = start_stop.on_press(|state: &mut State| state.start_automix());
    }
    let mut next = button_placeholder(k, "transport-next", "Next", false, false, is_playing);
    if is_playing {
        next = next.on_press(|state: &mut State| state.next_track());
    }
    let center = row()
        .key("transport-controls")
        .items_center()
        .gap(8.0)
        .child(pause)
        .child(start_stop)
        .child(next);

    let planned = format_planned_length(snapshot.planned_length_seconds);
    let left = row()
        .key("transport-planned")
        .items_center()
        .gap(8.0)
        .child(section(k, "Planned set length"))
        .child(
            row()
                .key("planned-length")
                .role("combobox")
                .label("Planned set length")
                .h(28.0)
                .px(9.0)
                .pt(2.0)
                .mb(2.0)
                .items_center()
                .radius(3.0)
                .fill(k.panel_deep)
                .border(1.0, k.border)
                .on_press(|state: &mut State| state.toggle_planned_length_menu())
                .child(text(planned).font(k.small()).color(k.text_soft)),
        );

    let right = row()
        .key("transport-right")
        .justify_end()
        .items_center()
        .gap(7.0)
        .child(
            row()
                .key("transport-runout")
                .items_center()
                .gap(7.0)
                .child(section(k, "Set ends in"))
                .child({
                    let runout = format_planned_remaining(
                        state
                            .live
                            .as_ref()
                            .and_then(|live| live.planned_remaining_seconds),
                    );
                    let value = text(runout.clone())
                        .key("transport-runout-value")
                        .font(k.numeric())
                        .color(k.text);
                    if runout == "—" {
                        value.mb(6.0)
                    } else {
                        value
                    }
                }),
        );

    let main = el()
        .w_full()
        .min_h(36.0)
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

    col()
        .key("transport-row")
        .role("region")
        .label("Transport")
        .w_full()
        .px(14.0)
        .py(8.0)
        .child(main)
}

fn bottom_columns(k: &Kit, state: &State) -> El {
    let k = *k;
    el().key("bottom-columns")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .px(14.0)
        .pt(4.0)
        .pb(12.0)
        .grid_columns(&[
            GridTrack::fixed(RAIL_WIDTH),
            GridTrack::new(0.0, 1.0),
            GridTrack::fixed(QUEUE_WIDTH),
        ])
        .gaps(0.0, 8.0)
        .grid_rows(&[GridTrack::fr(1.0)])
        .child(library_rail(&k, state))
        .child(song_list(&k, state))
        .child(queue_panel(&k, state))
}

fn panel(k: Kit) -> El {
    col()
        .h_full()
        .min_w(0.0)
        .min_h(0.0)
        .radius(4.0)
        .clip_rounded(4.0)
        .fill(k.panel)
        .border(1.0, k.border_soft)
}

#[derive(Clone, Copy, Default)]
struct ScrollThumbMetrics {
    max: f32,
    offset: f32,
    travel: f32,
}

fn scroll_thumb(viewport: El, k: Kit, viewport_key: &'static str, thumb_key: &'static str) -> El {
    let thumb_rect = Live::new([0.0; 4]);
    let metrics = Rc::new(Cell::new(ScrollThumbMetrics::default()));
    let update = thumb_rect.clone();
    let update_metrics = Rc::clone(&metrics);
    let viewport = viewport.on_scroll_offset(move |pos: ScrollPos| {
        let (rect, next) = scroll_thumb_geometry(pos);
        update_metrics.set(next);
        update.set(rect);
    });
    let (_, _, outer, viewport) = viewport.wrap_scroll_area((file!(), line!(), column!()));
    let drag_metrics = Rc::clone(&metrics);
    let thumb = el()
        .key(thumb_key)
        .absolute(0.0, 0.0)
        .live_rect(&thumb_rect)
        .radius(2.0)
        .fill(k.muted.alpha(0.55))
        .a11y_hidden()
        .on_drag_any(move |drag, tx| {
            let metrics = drag_metrics.get();
            if metrics.max <= 0.0 || metrics.travel <= 0.0 {
                return;
            }
            match drag.phase {
                Phase::Down => drag.data = metrics.offset,
                Phase::Move => {
                    let target = (drag.data + drag.dy * metrics.max / metrics.travel)
                        .clamp(0.0, metrics.max);
                    tx.scroll_to_y(viewport_key, target);
                }
                Phase::Up => {}
            }
        });
    outer.child(viewport).child(thumb)
}

fn scroll_thumb_geometry(pos: ScrollPos) -> ([f32; 4], ScrollThumbMetrics) {
    let width = pos.viewport[0];
    let height = pos.viewport[1];
    let max = pos.max[1];
    if max <= 0.0 || width <= 0.0 || height <= 0.0 {
        return ([0.0; 4], ScrollThumbMetrics::default());
    }
    let pad = 4.0;
    let track_h = (height - pad * 2.0).max(0.0);
    if track_h <= 0.0 {
        return ([0.0; 4], ScrollThumbMetrics::default());
    }
    let thumb_h = (height * height / (height + max)).clamp(22.0_f32.min(track_h), track_h);
    let ratio = (pos.offset[1] / max).clamp(0.0, 1.0);
    let travel = (track_h - thumb_h).max(0.0);
    let y = pad + travel * ratio;
    (
        [width - 6.0, y, 4.0, thumb_h],
        ScrollThumbMetrics {
            max,
            offset: pos.offset[1],
            travel,
        },
    )
}

fn library_rail(k: &Kit, state: &State) -> El {
    let k = *k;
    let snapshot = &state.snapshot;
    let track_count = state.library.tracks.len();
    let all_active = state.library_view == LibraryView::All;
    let all_tracks = row()
        .key("rail-all-tracks")
        .role("button")
        .label(format!("All tracks ({track_count})"))
        .h(28.0)
        .px(8.0)
        .gap(7.0)
        .items_center()
        .radius(3.0)
        .fill(if all_active {
            k.accent_soft
        } else {
            Color::TRANSPARENT
        })
        .border(1.0, if all_active { k.accent_line } else { k.border })
        .on_press(|state: &mut State| state.set_library_view(LibraryView::All))
        .child(library_mark(if all_active { k.accent } else { k.muted }))
        .child(
            text("All tracks")
                .font(k.body())
                .color(if all_active { k.text } else { k.text_soft })
                .grow(1.0),
        )
        .child(
            text(track_count.to_string())
                .font(k.numeric_small())
                .color(if all_active { k.accent } else { k.muted }),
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
    for progress in progress_entries(snapshot, &state.library, state.analysis_batch) {
        rail_children.push(analysis_card(k, progress));
    }
    rail_children.push(
        row()
            .w_full()
            .px(2.0)
            .pt(12.0)
            .pb(6.0)
            .child(section(k, "Crates")),
    );
    let mut crate_list = col()
        .key("crate-list")
        .w_full()
        .gap(6.0)
        .shrink()
        .min_h(0.0)
        .scroll(ScrollSpec::default());
    if state.library.crates.is_empty() {
        crate_list = crate_list.child(
            text("No crates yet")
                .font(TextStyle::new(10.5, 400.0))
                .color(k.dim)
                .px(2.0),
        );
    } else {
        for crate_record in &state.library.crates {
            crate_list = crate_list.child(crate_row(&k, state, crate_record));
        }
    }
    rail_children.push(scroll_thumb(
        crate_list,
        k,
        "crate-list",
        "crate-list-scroll-thumb",
    ));
    rail_children.push(
        row()
            .key("new-crate")
            .role("button")
            .label("New crate")
            .mt(6.0)
            .h(26.0)
            .px(7.0)
            .gap(5.0)
            .items_center()
            .radius(3.0)
            .border(1.0, k.border)
            .on_press(|state: &mut State| state.open_new_crate_dialog())
            .child(text("+ New crate").font(k.small()).color(k.text_soft)),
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
        .role("button")
        .label("Open session log folder")
        .gap(5.0)
        .items_center()
        .on_press(|state: &mut State, tx: &mut Tx| state.open_log_folder(tx))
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

fn crate_row(k: &Kit, state: &State, crate_record: &Crate) -> El {
    let k = *k;
    let crate_id = crate_record.crate_id;
    let name = crate_record.name.clone();
    let active = state.library_view == LibraryView::Crate(crate_id);
    let hovered = state.crate_drop_hover == Some(crate_id);
    let fill = if hovered {
        k.panel_3
    } else if active {
        k.accent_soft
    } else {
        Color::TRANSPARENT
    };
    let border = if hovered {
        k.accent
    } else if active {
        k.accent_line
    } else {
        k.border
    };
    row()
        .key(format!("crate-row-{crate_id}"))
        .role("button")
        .label(format!("Open crate {name}"))
        .a11y_selected(active)
        .h(26.0)
        .px(7.0)
        .gap(5.0)
        .items_center()
        .radius(3.0)
        .fill(fill)
        .border(1.0, border)
        .on_press(move |state: &mut State| {
            state.set_library_view(LibraryView::Crate(crate_id));
        })
        .on_drag_payload(move |_: &State| Some(DragPayload::new(CrateDrag { crate_id })))
        .drag_preview_label("crate")
        .accepts_payload(|_: &State, payload: &DragPayload| payload.is::<LibraryDrag>())
        .on_payload_hover(
            move |state: &mut State, hover: &PayloadHover, _tx: &mut Tx| match hover.phase() {
                PayloadHoverPhase::Enter | PayloadHoverPhase::Over => {
                    state.set_crate_hover(Some(crate_id));
                }
                PayloadHoverPhase::Leave => {
                    if state.crate_drop_hover == Some(crate_id) {
                        state.set_crate_hover(None);
                    }
                }
            },
        )
        .on_payload_drop(
            move |state: &mut State, payload: &DragPayload, _point: PointerEvent, _tx: &mut Tx| {
                if let Some(drag) = payload.downcast_ref::<LibraryDrag>() {
                    state.drop_selection_on_crate(crate_id, &drag.ids);
                }
            },
        )
        .child(folder_mark(k))
        .child(
            text(name.clone())
                .font(k.small())
                .color(if active { k.text } else { k.text_soft })
                .grow(1.0)
                .truncate()
                .pt(2.0),
        )
        .child(
            el().size(18.0, 18.0).center().child(
                text(crate_record.track_ids.len().to_string())
                    .font(k.numeric_small())
                    .color(if active { k.accent } else { k.muted })
                    .pt(2.0),
            ),
        )
        .child(
            el().key(format!("crate-rename-{crate_id}"))
                .role("button")
                .label(format!("Rename crate {name}"))
                .size(18.0, 18.0)
                .radius(3.0)
                .center()
                .on_press(move |state: &mut State| {
                    state.open_rename_crate_dialog(crate_id);
                })
                .child(text("✎").font(TextStyle::new(10.0, 500.0)).color(k.muted)),
        )
        .child(
            el().key(format!("crate-delete-{crate_id}"))
                .role("button")
                .label(format!("Delete crate {name}"))
                .size(18.0, 18.0)
                .radius(3.0)
                .center()
                .on_press(move |state: &mut State| {
                    state.open_delete_crate_dialog(crate_id);
                })
                .child(text("✕").font(TextStyle::new(10.0, 500.0)).color(k.muted)),
        )
}

struct ProgressEntry {
    key: &'static str,
    label: String,
    fraction: f32,
}

fn progress_entries(
    snapshot: &SessionSnapshot,
    library: &LibrarySnapshot,
    batch: crate::model::AnalysisBatch,
) -> Vec<ProgressEntry> {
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
        let fraction = batch.fraction(analysing.iter().sum::<f64>(), count);
        entries.push(ProgressEntry {
            key: "analysis-tracks",
            label: format!(
                "Analysing {count} track{}",
                if count == 1 { "" } else { "s" }
            ),
            fraction: fraction as f32,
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
    let visible = state.visible_library_tracks();
    let track_count = state.view_track_count();
    let total_duration = state.view_total_duration();
    let view_name = match state.library_view {
        LibraryView::All => "All tracks".to_string(),
        LibraryView::Crate(crate_id) => state
            .library
            .crates
            .iter()
            .find(|crate_record| crate_record.crate_id == crate_id)
            .map(|crate_record| crate_record.name.clone())
            .unwrap_or_else(|| "Crate".to_string()),
    };
    let has_search = !state.search.text.is_empty();
    let mut search = el().key("library-search-box").w(174.0).h(26.0).child(
        text_input(&state.search, TextStyle::new(11.0, 400.0))
            .key("library-search")
            .role("searchbox")
            .label("Search title or artist")
            .single_line()
            .h(26.0)
            .w_full()
            .pl(8.0)
            .pr(if has_search { 24.0 } else { 8.0 })
            .align_y(Align::Center)
            .radius(3.0)
            .fill(k.panel_deep)
            .border(1.0, k.border)
            .color(k.text)
            .placeholder("Search title or artist", k.dim)
            .on_edit(|state: &mut State| &mut state.search),
    );
    if has_search {
        search = search.child(
            el()
                .key("library-search-clear")
                .role("button")
                .label("Clear search")
                .absolute(152.0, 4.0)
                .size(18.0, 18.0)
                .center()
                .radius(3.0)
                .on_press(|state: &mut State| state.clear_search())
                .child(text("×").font(TextStyle::new(12.0, 500.0)).color(k.muted)),
        );
    }
    let mut header = row()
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
                    text(view_name)
                        .key("song-list-title")
                        .font(TextStyle::new(12.5, 600.0))
                        .color(k.text),
                )
                .child(
                    text(format!(
                        "{} · {} track{}",
                        format_total_time(total_duration),
                        track_count,
                        if track_count == 1 { "" } else { "s" }
                    ))
                    .key("song-list-total")
                    .font(k.small())
                    .color(k.dim),
                ),
        )
        .child(search);
    if let LibraryView::Crate(crate_id) = state.library_view {
        header = header.child(small_bar_button(
            k,
            "queue-crate",
            "Queue crate",
            move |state: &mut State| state.queue_crate(crate_id),
        ));
    }

    let selection = selection_bar(&k, state);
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
        .child(column_title(k, state, LibrarySortColumn::Status, false))
        .child(el());

    let mut rows = col()
        .key("song-rows")
        .w_full()
        .grow(1.0)
        .shrink()
        .min_h(0.0)
        .scroll(ScrollSpec::default());
    if visible.is_empty() {
        let empty_message = if state.library.tracks.is_empty() {
            "No tracks in the Library yet"
        } else if track_count == 0 && matches!(state.library_view, LibraryView::Crate(_)) {
            "This crate is empty"
        } else {
            "No tracks match the search"
        };
        rows = rows.child(
            col()
                .w_full()
                .py(24.0)
                .center()
                .child(text(empty_message).font(k.small()).color(k.dim)),
        );
    } else {
        let crate_id = match state.library_view {
            LibraryView::All => None,
            LibraryView::Crate(crate_id) => Some(crate_id),
        };
        for (index, track) in visible.iter().enumerate() {
            rows = rows.child(track_row(k, state, track, index, crate_id));
        }
    }

    panel(k)
        .key("song-list")
        .role("region")
        .label("Song list")
        .child(header)
        .children(selection)
        .child(col_head)
        .child(scroll_thumb(rows, k, "song-rows", "song-rows-scroll-thumb"))
}

fn selection_bar(k: &Kit, state: &State) -> Option<El> {
    if state.selected_tracks.is_empty() {
        return None;
    }
    let k = *k;
    let count = state.selected_tracks.len();
    let in_crate = matches!(state.library_view, LibraryView::Crate(_));
    let mut buttons = row().items_center().gap(4.0).flex_wrap().child(
        text(format!("{count} selected"))
            .key("selection-count")
            .font(k.small())
            .color(k.muted),
    );
    buttons = buttons.child(small_bar_button(
        k,
        "add-to-crate-menu",
        "Add to crate ▾",
        |state: &mut State| state.toggle_crate_menu(),
    ));
    buttons = buttons.child(small_bar_button(
        k,
        "add-selected-new-crate",
        "Add selected to new crate…",
        |state: &mut State| state.open_new_crate_from_selection(),
    ));
    if in_crate {
        buttons = buttons.child(small_bar_button(
            k,
            "remove-selected-from-crate",
            "Remove selected from crate",
            |state: &mut State| state.remove_selected_from_current_crate(),
        ));
    }
    Some(
        col()
            .key("selection-bar")
            .w_full()
            .px(10.0)
            .py(5.0)
            .gap(4.0)
            .border_sides([0.0, 0.0, 1.0, 0.0], k.border_soft)
            .child(buttons),
    )
}

fn crate_menu_overlay(k: &Kit, state: &State) -> El {
    let k = *k;
    let mut menu = col()
        .key("crate-menu")
        .role("menu")
        .label("Add selected tracks to a crate")
        .anchored("add-to-crate-menu", rune::Side::Bottom, Align::Start, 4.0)
        .modal(true, |state: &mut State| state.close_crate_menu())
        .w(220.0)
        .gap(1.0)
        .px(6.0)
        .py(4.0)
        .radius(3.0)
        .fill(k.panel_deep)
        .border(1.0, k.border);
    if state.library.crates.is_empty() {
        menu = menu.child(
            text("No crates yet")
                .font(TextStyle::new(10.0, 400.0))
                .color(k.dim),
        );
    } else {
        for crate_record in &state.library.crates {
            let crate_id = crate_record.crate_id;
            let name = crate_record.name.clone();
            menu = menu.child(
                row()
                    .key(format!("crate-menu-item-{crate_id}"))
                    .role("menuitem")
                    .label(format!("Add selection to crate {name}"))
                    .h(22.0)
                    .px(6.0)
                    .items_center()
                    .radius(2.0)
                    .on_press(move |state: &mut State| {
                        state.add_selected_to_crate(crate_id);
                    })
                    .child(text(name).font(k.small()).color(k.text_soft)),
            );
        }
    }
    menu
}

const PLANNED_LENGTH_OPTIONS: &[(&str, &str, Option<f64>)] = &[
    ("planned-length-off", "Off", None),
    ("planned-length-30m", "30 min", Some(1800.0)),
    ("planned-length-1h", "1 h", Some(3600.0)),
    ("planned-length-90m", "1.5 h", Some(5400.0)),
    ("planned-length-2h", "2 h", Some(7200.0)),
];

fn planned_length_menu_overlay(k: &Kit) -> El {
    let k = *k;
    let mut menu = col()
        .key("planned-length-menu")
        .role("menu")
        .label("Planned set length")
        .anchored("planned-length", rune::Side::Bottom, Align::Start, 4.0)
        .modal(true, |state: &mut State| state.close_planned_length_menu())
        .w(150.0)
        .gap(1.0)
        .px(6.0)
        .py(4.0)
        .radius(3.0)
        .fill(k.panel_deep)
        .border(1.0, k.border);
    for &(key, label, seconds) in PLANNED_LENGTH_OPTIONS {
        menu = menu.child(planned_length_option(
            k,
            key,
            label,
            move |state: &mut State| {
                state.choose_planned_length(seconds);
            },
        ));
    }
    menu.child(planned_length_option(
        k,
        "planned-length-custom",
        "Custom…",
        |state: &mut State| state.open_custom_planned_length_dialog(),
    ))
}

fn planned_length_option(
    k: Kit,
    key: &'static str,
    label: &'static str,
    on_press: impl Fn(&mut State) + 'static,
) -> El {
    row()
        .key(key)
        .role("menuitem")
        .label(label)
        .h(22.0)
        .px(6.0)
        .items_center()
        .radius(2.0)
        .on_press(on_press)
        .child(text(label).font(k.small()).color(k.text_soft))
}

fn modal_scrim(key: &str, panel: El) -> El {
    el().key(key)
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .fill(Color::BLACK.alpha(0.45))
        .center()
        .child(panel)
}

fn planned_length_dialog_overlay(k: &Kit, state: &State) -> El {
    let k = *k;
    let can_confirm = planned_length_minutes_to_seconds(&state.planned_length_input.text).is_some();
    let cancel = button_placeholder(k, "planned-length-cancel", "Cancel", false, false, true)
        .on_press(|state: &mut State, _tx: &mut Tx| state.cancel_custom_planned_length_dialog());
    let mut confirm = button_placeholder(
        k,
        "planned-length-confirm",
        "Set length",
        true,
        false,
        can_confirm,
    );
    if can_confirm {
        confirm = confirm.on_press(|state: &mut State, _tx: &mut Tx| state.confirm_custom_planned_length());
    }
    let panel = col()
        .key("planned-length-dialog")
        .role("dialog")
        .label("Custom planned set length")
        .modal(true, |state: &mut State| {
            state.cancel_custom_planned_length_dialog()
        })
        .w(320.0)
        .px(16.0)
        .py(14.0)
        .gap(10.0)
        .radius(5.0)
        .fill(k.panel)
        .border(1.0, k.border)
        .child(
            text("Custom planned set length")
                .key("planned-length-dialog-title")
                .font(TextStyle::new(14.0, 600.0))
                .color(k.text),
        )
        .child(
            text("Planned set length in minutes.")
                .key("planned-length-dialog-body")
                .font(k.small())
                .color(k.muted)
                .wrap(),
        )
        .child(
            text_input(&state.planned_length_input, TextStyle::new(12.0, 400.0))
                .key("planned-length-input")
                .role("textbox")
                .label("Planned set length in minutes")
                .single_line()
                .h(30.0)
                .w_full()
                .px(8.0)
                .align_y(Align::Center)
                .radius(3.0)
                .fill(k.panel_deep)
                .border(1.0, k.border)
                .color(k.text)
                .placeholder("Minutes", k.dim)
                .autofocus()
                .on_edit(|state: &mut State| &mut state.planned_length_input)
                .on_submit(|state: &mut State, _| state.confirm_custom_planned_length()),
        )
        .child(
            row()
                .w_full()
                .justify_end()
                .gap(6.0)
                .child(cancel)
                .child(confirm),
        );
    modal_scrim("planned-length-dialog-scrim", panel)
}

fn stop_dialog_overlay(k: &Kit) -> El {
    let k = *k;
    let cancel = button_placeholder(k, "stop-cancel", "Cancel", false, false, true)
        .on_press(|state: &mut State, _tx: &mut Tx| state.cancel_stop());
    let confirm = button_placeholder(k, "stop-confirm", "End session", false, true, true)
        .on_press(|state: &mut State, _tx: &mut Tx| state.confirm_stop());
    let panel = col()
        .key("stop-dialog")
        .role("dialog")
        .label("End the session? Music fades out.")
        .modal(true, |state: &mut State| state.cancel_stop())
        .w(320.0)
        .px(16.0)
        .py(14.0)
        .gap(10.0)
        .radius(5.0)
        .fill(k.panel)
        .border(1.0, k.border)
        .child(
            text("Stop Automix")
                .key("stop-dialog-title")
                .font(TextStyle::new(14.0, 600.0))
                .color(k.text),
        )
        .child(
            text("End the session? Music fades out.")
                .key("stop-dialog-body")
                .font(k.small())
                .color(k.muted)
                .wrap(),
        )
        .child(
            row()
                .w_full()
                .justify_end()
                .gap(6.0)
                .child(cancel)
                .child(confirm),
        );
    modal_scrim("stop-dialog-scrim", panel)
}

fn close_dialog_overlay(k: &Kit) -> El {
    let k = *k;
    let cancel = button_placeholder(k, "close-cancel", "Cancel", false, false, true)
        .on_press(|state: &mut State, _tx: &mut Tx| state.cancel_close());
    let confirm = button_placeholder(k, "close-confirm", "Close window", false, true, true)
        .on_press(|state: &mut State, tx: &mut Tx| state.confirm_close(tx));
    let panel = col()
        .key("close-dialog")
        .role("dialog")
        .label("Stop music and close?")
        .modal(true, |state: &mut State| state.cancel_close())
        .w(340.0)
        .px(16.0)
        .py(14.0)
        .gap(10.0)
        .radius(5.0)
        .fill(k.panel)
        .border(1.0, k.border)
        .child(
            text("Stop music and close?")
                .key("close-dialog-title")
                .font(TextStyle::new(14.0, 600.0))
                .color(k.text),
        )
        .child(
            text("Closing the window stops playback and ends the session.")
                .key("close-dialog-body")
                .font(k.small())
                .color(k.muted)
                .wrap(),
        )
        .child(
            row()
                .w_full()
                .justify_end()
                .gap(6.0)
                .child(cancel)
                .child(confirm),
        );
    modal_scrim("close-dialog-scrim", panel)
}

fn settings_dialog_overlay(k: &Kit, state: &State) -> El {
    let k = *k;
    let behavior = state.snapshot.queue_end_behavior;
    let option = |key: &'static str,
                  title: &'static str,
                  description: &'static str,
                  value: QueueEndBehavior| {
        let selected = behavior == value;
        row()
            .key(key)
            .role("button")
            .label(format!("Queue end behaviour: {title}"))
            .a11y_selected(selected)
            .w_full()
            .px(10.0)
            .py(8.0)
            .gap(8.0)
            .items_center()
            .radius(4.0)
            .fill(if selected { k.accent_soft } else { k.panel_deep })
            .border(1.0, if selected { k.accent } else { k.border })
            .on_press(move |state: &mut State| state.set_queue_end_behavior(value))
            .child(
                el().size(12.0, 12.0)
                    .radius(6.0)
                    .border(2.0, if selected { k.accent } else { k.dim })
                    .center()
                    .child(
                        el().size(6.0, 6.0)
                            .radius(3.0)
                            .fill(if selected { k.accent } else { Color::TRANSPARENT }),
                    ),
            )
            .child(
                col()
                    .gap(2.0)
                    .child(
                        text(title)
                            .font(TextStyle::new(12.0, 600.0))
                            .color(k.text),
                    )
                    .child(
                        text(description)
                            .font(TextStyle::new(10.5, 400.0))
                            .color(k.muted),
                    ),
            )
    };
    let log_path = state
        .snapshot
        .log_directory
        .clone()
        .unwrap_or_else(|| "No session log yet".to_string());
    let log_open = button_placeholder(k, "settings-log-folder", "Open", false, false, true)
        .h(24.0)
        .px(8.0)
        .on_press(|state: &mut State, tx: &mut Tx| state.open_log_folder(tx));
    let audio_status = if let Some(error) = state
        .snapshot
        .errors
        .iter()
        .find(|error| error.code == "audio_error")
    {
        format!("Audio error · {}", error.message)
    } else {
        match state.snapshot.playback_state {
            TransportState::Playing => "Default output · playing".to_string(),
            TransportState::Paused => "Default output · paused".to_string(),
            TransportState::Stopped => "Default output · ready".to_string(),
        }
    };
    let engine_status = match state.connection {
        ConnectionState::Connecting => state.connection.status_label().to_string(),
        ConnectionState::Failed { .. } => state.connection.status_label().to_string(),
        ConnectionState::Connected => format!(
            "{} · Library open · {} tracks · {} crates",
            state.connection.status_label(),
            state.library.tracks.len(),
            state.library.crates.len()
        ),
    };
    let versions = format!(
        "UI {} · Brain {} · Engine {} · Protocol {}",
        env!("CARGO_PKG_VERSION"),
        state.brain_version.as_deref().unwrap_or("—"),
        state.snapshot.engine_version.as_deref().unwrap_or("—"),
        PROTOCOL_VERSION
    );
    let kv_row = |key: &'static str, label: &'static str, value: String| {
        row()
            .key(key)
            .w_full()
            .gap(12.0)
            .items_center()
            .child(
                text(label)
                    .w(74.0)
                    .font(TextStyle::new(10.5, 500.0))
                    .color(k.dim),
            )
            .child(
                text(value)
                    .font(TextStyle::new(11.0, 400.0))
                    .color(k.text_soft),
            )
    };
    let panel = col()
        .key("settings-dialog")
        .role("dialog")
        .label("Settings")
        .modal(true, |state: &mut State| state.close_settings())
        .w(500.0)
        .px(18.0)
        .py(16.0)
        .gap(10.0)
        .radius(5.0)
        .fill(k.panel)
        .border(1.0, k.border)
        .child(
            text("Settings")
                .key("settings-dialog-title")
                .font(TextStyle::new(14.0, 600.0))
                .color(k.text),
        )
        .child(
            text("Queue end behaviour")
                .font(TextStyle::new(11.0, 500.0))
                .color(k.text_soft),
        )
        .child(option(
            "queue-end-repeat",
            "Repeat",
            "Start a fresh Pass over the tracks already played in this Session.",
            QueueEndBehavior::Repeat,
        ))
        .child(option(
            "queue-end-stop",
            "Stop",
            "End the Session when the Queue drains.",
            QueueEndBehavior::Stop,
        ))
        .child(
            text("Repeat is the default. Saved on this machine and kept across launches.")
                .font(TextStyle::new(10.0, 400.0))
                .color(k.dim),
        )
        .child(el().w_full().h(1.0).fill(k.border_soft))
        .child(
            row()
                .key("settings-log-folder-row")
                .w_full()
                .gap(12.0)
                .items_center()
                .child(
                    text("Log folder")
                        .w(74.0)
                        .font(TextStyle::new(10.5, 500.0))
                        .color(k.dim),
                )
                .child(
                    text(log_path)
                        .font(k.mono())
                        .color(k.text_soft)
                        .truncate(),
                )
                .child(log_open),
        )
        .child(kv_row("settings-audio-status", "Audio", audio_status))
        .child(kv_row("settings-engine-status", "Engine", engine_status))
        .child(kv_row("settings-versions", "Versions", versions))
        .child(
            row()
                .w_full()
                .justify_end()
                .child(
                    button_placeholder(k, "settings-done", "Done", true, false, true)
                        .on_press(|state: &mut State, _tx: &mut Tx| state.close_settings()),
                ),
        );
    modal_scrim("settings-dialog-scrim", panel)
}

fn small_bar_button(
    k: Kit,
    key: &'static str,
    label: &str,
    on_press: impl Fn(&mut State) + 'static,
) -> El {
    row()
        .key(key)
        .role("button")
        .label(label)
        .h(22.0)
        .px(8.0)
        .items_center()
        .justify_center()
        .radius(3.0)
        .fill(k.button)
        .border(1.0, k.button_border)
        .on_press(on_press)
        .child(
            text(label)
                .font(TextStyle::new(10.0, 500.0))
                .color(k.text_soft),
        )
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
        .key("diagnostics-list")
        .w_full()
        .px(14.0)
        .pb(10.0)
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

fn track_row(
    k: Kit,
    state: &State,
    track: &LibraryTrack,
    index: usize,
    crate_id: Option<usize>,
) -> El {
    let snapshot = &state.snapshot;
    let track_id = track.track_id;
    let queued = snapshot.queue.contains(&track_id);
    let selected = state.selected_tracks.contains(&track_id);
    let row_bg = if selected {
        k.accent_soft
    } else if index % 2 == 1 {
        k.row_alt
    } else {
        k.panel
    };
    let (status_text, status_color, can_reanalyse) = match &track.analysis_status {
        AnalysisStatus::Unanalysed => ("Unanalysed".to_string(), k.dim, true),
        AnalysisStatus::Analysing { progress } => (
            format!("Analysing {:.0}%", progress * 100.0),
            k.amber,
            false,
        ),
        AnalysisStatus::Analysed => ("Analysed".to_string(), k.green, true),
        AnalysisStatus::Failed { .. } => ("Failed".to_string(), k.red, true),
    };
    let mut status_cell = row()
        .w_full()
        .justify_between()
        .items_center()
        .gap(5.0)
        .child(
            row()
                .items_center()
                .gap(5.0)
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .child(el().size(5.0, 5.0).radius(2.5).fill(status_color))
                .child(
                    text(status_text)
                        .font(TextStyle::new(10.0, 500.0))
                        .color(status_color)
                        .truncate(),
                ),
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
                .shrink_by(0.0)
                .on_press(move |state: &mut State| state.request_reanalyse(track_id))
                .child(
                    text("Re-analyse")
                        .font(TextStyle::new(9.5, 600.0))
                        .color(k.text_soft),
                ),
        );
    }
    let remove_from_crate = match crate_id {
        Some(_) => el()
            .key(format!("crate-remove-track-{track_id}"))
            .role("button")
            .label(format!("Remove track {track_id} from crate"))
            .size(20.0, 20.0)
            .radius(3.0)
            .center()
            .on_press(move |state: &mut State| {
                state.remove_track_from_current_crate(track_id);
            })
            .child(text("✕").font(TextStyle::new(10.0, 500.0)).color(k.muted)),
        None => el().size(20.0, 20.0),
    };
    let queue_reason = state.queue_disabled_reason(track_id);
    let mut queue_button = el()
        .key(format!("queue-track-{track_id}"))
        .role("button")
        .h(20.0)
        .px(5.0)
        .items_center()
        .justify_center()
        .radius(3.0);
    queue_button = match queue_reason {
        Some(reason) => queue_button
            .label(reason)
            .aria_disabled(true)
            .disabled(true)
            .fill(k.panel_deep)
            .border(1.0, k.border_soft)
            .child(
                text("+ Queue")
                    .font(TextStyle::new(9.0, 600.0))
                    .color(k.dim),
            ),
        None => queue_button
            .label("Add to the Queue below the latest Pin")
            .fill(k.button)
            .border(1.0, k.button_border)
            .on_press(move |state: &mut State| state.queue_track(track_id))
            .child(
                text("+ Queue")
                    .font(TextStyle::new(9.0, 600.0))
                    .color(k.text_soft),
            ),
    };
    row()
        .key(format!("track-row-{track_id}"))
        .role("option")
        .a11y_selected(selected)
        .w_full()
        .px(10.0)
        .h(30.0)
        .gaps(0.0, 4.0)
        .items_center()
        .fill(row_bg)
        .border_sides([0.0, 0.0, 0.0, if selected { 2.0 } else { 0.0 }], k.accent)
        .grid_columns(&song_columns())
        .opacity(if queued { 0.55 } else { 1.0 })
        .on_press(move |state: &mut State, tx: &mut Tx| {
            state.select_track(track_id, tx.mods());
        })
        .on_double_press(move |state: &mut State, _tx: &mut Tx| {
            state.queue_track(track_id);
        })
        .on_drag_payload(move |state: &State| {
            let ids = state.drag_track_ids(track_id);
            Some(DragPayload::new(LibraryDrag { ids }))
        })
        .drag_preview_label("tracks")
        .on_payload_drag_start(|state: &mut State, _, _| {
            state.set_crate_hover(None);
            state.set_queue_hover(false);
        })
        .on_payload_drag_end(|state: &mut State, _, _| {
            state.set_crate_hover(None);
            state.set_queue_hover(false);
        })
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
        .child(
            row()
                .items_center()
                .gap(3.0)
                .child(queue_button)
                .child(remove_from_crate),
        )
}

fn song_columns() -> [GridTrack; 8] {
    [
        GridTrack::new(0.0, 1.3),
        GridTrack::new(0.0, 1.0),
        GridTrack::fixed(58.0),
        GridTrack::fixed(48.0),
        GridTrack::fixed(48.0),
        GridTrack::fixed(60.0),
        GridTrack::fixed(138.0),
        GridTrack::fixed(84.0),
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

fn queue_panel(k: &Kit, state: &State) -> El {
    let k = *k;
    let snapshot = &state.snapshot;
    let order_reason = state.order_queue_disabled_reason();
    let can_order = order_reason.is_none();
    let (order_bg, order_border, order_fg) = if !can_order {
        (k.panel_deep, k.border_soft, k.muted)
    } else if !snapshot.queue_ordered {
        (k.button, k.accent_line, k.text)
    } else {
        (k.button, k.button_border, k.text)
    };
    let mut order_button = row()
        .key("order-queue")
        .role("button")
        .label("Order queue")
        .aria_disabled(!can_order)
        .h(30.0)
        .px(13.0)
        .items_center()
        .justify_center()
        .radius(3.0)
        .fill(order_bg)
        .border(1.0, order_border)
        .child(
            text("Order queue")
                .font(TextStyle::new(11.5, 600.0))
                .color(order_fg),
        );
    if let Some(reason) = order_reason {
        order_button = order_button.description(reason);
    } else {
        order_button = order_button.on_press(|state: &mut State| state.order_queue());
    }
    let ordered = snapshot.queue_ordered;
    let (badge_text, badge_bg, badge_fg, badge_border) = if ordered {
        ("Ordered", k.green.alpha(0.10), k.green, k.green.alpha(0.26))
    } else {
        (
            "Unordered",
            k.amber.alpha(0.10),
            k.amber,
            k.amber.alpha(0.28),
        )
    };
    let queue_total_duration: f64 = snapshot
        .queue
        .iter()
        .filter_map(|track_id| {
            find_track(snapshot, *track_id)
                .map(|features| features.duration)
                .or_else(|| {
                    state
                        .library
                        .tracks
                        .iter()
                        .find(|track| track.track_id == *track_id)
                        .map(|track| track.duration)
                })
        })
        .filter(|duration| duration.is_finite() && *duration > 0.0)
        .sum();
    let header = row()
        .w_full()
        .px(10.0)
        .pt(8.0)
        .pb(6.0)
        .gap(7.0)
        .items_center()
        .border_sides([0.0, 0.0, 1.0, 0.0], k.border_soft)
        .child(
            text("Queue")
                .font(TextStyle::new(12.5, 600.0))
                .color(k.text),
        )
        .child(
            text(format!(
                "{} · {} track{}",
                format_total_time(queue_total_duration),
                snapshot.queue.len(),
                if snapshot.queue.len() == 1 { "" } else { "s" }
            ))
            .key("queue-count")
            .font(k.small())
            .color(k.muted),
        )
        .child(
            row()
                .key("queue-order-badge")
                .label(if ordered { "Queue ordered" } else { "Queue unordered" })
                .h(18.0)
                .px(5.0)
                .items_center()
                .radius(2.0)
                .fill(badge_bg)
                .border(1.0, badge_border)
                .child(
                    text(badge_text)
                        .font(TextStyle::new(8.5, 700.0))
                        .color(badge_fg)
                        .text_case(TextCase::Uppercase),
                ),
        )
        .child(el().grow(1.0))
        .child(order_button);

    let queue_gate_warning = if snapshot.queue.is_empty() {
        None
    } else {
        state.start_gating_warning()
    };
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
                text("Press + Queue or double-click an analysed track, or drag a track or Crate here.")
                    .font(TextStyle::new(10.5, 400.0))
                    .color(k.dim)
                    .wrap()
                    .align(Align::Center),
            )
    } else {
        let needs_more = queue_gate_warning.is_some();
        let mut rows = col()
            .key("queue-rows")
            .w_full()
            .shrink()
            .min_h(0.0)
            .scroll(ScrollSpec::default());
        if !needs_more {
            rows = rows.grow(1.0);
        }
        for (index, track_id) in snapshot.queue.iter().copied().enumerate() {
            rows = rows.child(queue_row(k, state, snapshot, index, track_id));
        }
        let mut content = col().w_full().grow(1.0).min_h(0.0).shrink();
        content = content.child(scroll_thumb(rows, k, "queue-rows", "queue-rows-scroll-thumb"));
        if let Some(warning) = queue_gate_warning {
            content = content.child(
                col()
                    .key("queue-needs-more")
                    .w_full()
                    .grow(1.0)
                    .min_h(0.0)
                    .center()
                    .px(24.0)
                    .gap(6.0)
                    .child(
                        text("Not enough tracks to start")
                            .font(TextStyle::new(12.0, 600.0))
                            .color(k.text_soft),
                    )
                    .child(
                        text(warning)
                            .font(TextStyle::new(10.5, 400.0))
                            .color(k.dim)
                            .wrap()
                            .align(Align::Center),
                    ),
            );
        }
        content
    };

    panel(k)
        .key("queue-panel")
        .role("region")
        .label("Queue panel")
        .fill(if state.queue_drop_hover {
            k.panel_3
        } else {
            k.panel
        })
        .border(
            1.0,
            if state.queue_drop_hover {
                k.accent
            } else {
                k.border_soft
            },
        )
        .accepts_payload(|_: &State, payload: &DragPayload| {
            payload.is::<CrateDrag>() || payload.is::<LibraryDrag>()
        })
        .on_payload_hover(
            |state: &mut State, hover: &PayloadHover, _tx: &mut Tx| match hover.phase() {
                PayloadHoverPhase::Enter | PayloadHoverPhase::Over => state.set_queue_hover(true),
                PayloadHoverPhase::Leave => {
                    if state.queue_drop_hover {
                        state.set_queue_hover(false);
                    }
                }
            },
        )
        .on_payload_drag_end(|state: &mut State, _, _| state.set_queue_hover(false))
        .on_payload_drop(
            |state: &mut State, payload: &DragPayload, _point: PointerEvent, _tx: &mut Tx| {
                if let Some(drag) = payload.downcast_ref::<CrateDrag>() {
                    state.drop_crate_on_queue(drag.crate_id);
                } else if let Some(drag) = payload.downcast_ref::<LibraryDrag>() {
                    state.drop_tracks_on_queue(&drag.ids);
                }
            },
        )
        .child(header)
        .child(body)
}

fn queue_row(
    k: Kit,
    state: &State,
    snapshot: &SessionSnapshot,
    index: usize,
    track_id: usize,
) -> El {
    let features = find_track(snapshot, track_id);
    let library_track = state
        .library
        .tracks
        .iter()
        .find(|track| track.track_id == track_id);
    let locked = snapshot.preload_lock.active && snapshot.preload_lock.track_id == Some(track_id);
    let pinned = snapshot.pins.contains(&index);
    let is_next = snapshot.next_track_id == Some(track_id);
    let (drop_before, drop_after) = match state.queue_drop_hint {
        Some((target_id, after)) if target_id == track_id => (!after, after),
        _ => (false, false),
    };
    let feature_text = |value: Option<&str>| {
        value
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string)
    };
    let title = feature_text(features.and_then(|features| features.title.as_deref()))
        .or_else(|| library_track.map(|track| track.title.clone()))
        .unwrap_or_else(|| format!("Track {track_id}"));
    let artist = feature_text(features.and_then(|features| features.artist.as_deref()))
        .or_else(|| {
            library_track
                .and_then(|track| track.artist.clone())
                .and_then(|artist| feature_text(Some(&artist)))
        })
        .unwrap_or_else(|| "Unknown artist".to_string());
    let bpm = features
        .map(|features| features.bpm)
        .or_else(|| library_track.map(|track| track.bpm))
        .unwrap_or(0.0);
    let bpm_text = if bpm.is_finite() && bpm > 0.0 {
        format!("{} BPM", format_bpm(bpm))
    } else {
        "— BPM".to_string()
    };
    let key = feature_text(features.map(|features| features.key.as_str()))
        .or_else(|| library_track.and_then(|track| feature_text(Some(&track.key))))
        .unwrap_or_else(|| "—".to_string());
    let duration = features
        .map(|features| features.duration)
        .filter(|duration| duration.is_finite() && *duration > 0.0)
        .or_else(|| {
            library_track
                .map(|track| track.duration)
                .filter(|duration| duration.is_finite() && *duration > 0.0)
        });
    let duration_text = duration
        .map(format_time)
        .unwrap_or_else(|| "—".to_string());
    let energy = features
        .and_then(|features| features.energy_rating)
        .or_else(|| library_track.and_then(|track| track.energy_rating));
    let info = col()
        .grow(1.0)
        .min_w(0.0)
        .gap(2.0)
        .child(
            text(title.clone())
                .font(TextStyle::new(13.0, 600.0))
                .color(if locked { k.text } else { k.text_soft })
                .truncate(),
        )
        .child(
            row()
                .items_center()
                .gap(5.0)
                .child(
                    text(artist.clone())
                        .font(TextStyle::new(10.5, 400.0))
                        .color(k.muted)
                        .grow(1.0)
                        .truncate(),
                )
                .children(
                    is_next
                        .then(|| badge("Next", k.panel_3, k.muted, k.border))
                        .map(|badge| badge.key(format!("queue-next-{index}"))),
                )
                .children(
                    pinned
                        .then(|| badge("Pin", k.panel_3, k.accent, k.accent_line))
                        .map(|badge| badge.key(format!("queue-pin-{index}"))),
                )
                .children(
                    locked
                        .then(|| badge("Lock", k.accent_soft, k.accent, k.accent_line))
                        .map(|badge| badge.key(format!("queue-lock-{index}"))),
                ),
        );
    let initial = title
        .chars()
        .next()
        .map(|c| c.to_uppercase().collect::<String>())
        .unwrap_or_default();
    let artwork = if let Some(pixels) = state.art.get(&track_id).and_then(|art| art.as_ref()) {
        el().key(format!("queue-art-{index}"))
            .size(44.0, 44.0)
            .radius(4.0)
            .clip_rounded(4.0)
            .border(1.0, k.border_soft)
            .child(
                el().key(format!("queue-art-image-{index}"))
                    .size(44.0, 44.0)
                    .radius(4.0)
                    .pixels_fit(pixels, SurfaceFit::Fill),
            )
    } else {
        el().key(format!("queue-art-{index}"))
            .size(44.0, 44.0)
            .radius(4.0)
            .center()
            .fill(k.panel_3)
            .border(1.0, k.border_soft)
            .child(
                text(initial)
                    .key(format!("queue-art-placeholder-{index}"))
                    .font(TextStyle::new(16.0, 600.0))
                    .color(k.dim),
            )
    };
    let key_known = key != "—";
    let metadata = col()
        .items_end()
        .gap(2.0)
        .shrink()
        .child(
            text(bpm_text)
                .font(TextStyle::new(10.5, 600.0))
                .color(if bpm.is_finite() && bpm > 0.0 {
                    k.text
                } else {
                    k.dim
                }),
        )
        .child(
            row()
                .items_baseline()
                .gap(5.0)
                .child(
                    row()
                        .key(format!("queue-meta-key-{index}"))
                        .w(20.0)
                        .justify_end()
                        .child(
                            text(key)
                                .font(k.numeric_small())
                                .color(if key_known { k.accent } else { k.dim }),
                        ),
                )
                .child(
                    row()
                        .key(format!("queue-meta-energy-{index}"))
                        .w(20.0)
                        .justify_end()
                        .child(
                            text(
                                energy
                                    .map(|rating| format!("E{rating}"))
                                    .unwrap_or_else(|| "E—".to_string()),
                            )
                            .font(k.tiny())
                            .color(if energy.is_some() { k.muted } else { k.dim }),
                        ),
                )
                .child(
                    row()
                        .key(format!("queue-meta-time-{index}"))
                        .w(30.0)
                        .justify_end()
                        .child(text(duration_text).font(k.numeric_small()).color(k.muted)),
                ),
        );
    let (drop_top, drop_bottom, drop_color) = if drop_before {
        (2.0, 0.0, k.accent)
    } else if drop_after {
        (0.0, 2.0, k.accent)
    } else {
        (0.0, 1.0, k.border_soft)
    };
    let drag_preview = format!("{title} — {artist}");
    row()
        .key(format!("queue-row-{index}"))
        .w_full()
        .h(QUEUE_ROW_HEIGHT)
        .px(10.0)
        .py(8.0)
        .gap(9.0)
        .items_center()
        .border_sides([drop_top, 0.0, drop_bottom, 0.0], drop_color)
        .fill(if locked {
            k.accent_soft
        } else if index % 2 == 1 {
            k.row_alt
        } else {
            Color::TRANSPARENT
        })
        .cursor(Cursor::Grab)
        .on_drag_payload(move |state: &State| {
            state
                .snapshot
                .queue
                .contains(&track_id)
                .then(|| DragPayload::new(QueueDrag { track_id }))
        })
        .drag_preview_label(drag_preview)
        .on_payload_drag_start(|state: &mut State, _, _| state.queue_drop_hint = None)
        .on_payload_drag_end(|state: &mut State, _, _| state.queue_drop_hint = None)
        .accepts_payload(|_: &State, payload: &DragPayload| payload.is::<QueueDrag>())
        .on_payload_hover(move |state: &mut State, hover: &PayloadHover, _tx: &mut Tx| {
            match hover.phase() {
                PayloadHoverPhase::Enter | PayloadHoverPhase::Over => {
                    let after = hover.point().is_some_and(|point| drop_after_row(point.y));
                    let dragged = hover
                        .downcast_ref::<QueueDrag>()
                        .map(|drag| drag.track_id);
                    if dragged == Some(track_id) {
                        state.queue_drop_hint = None;
                    } else {
                        state.queue_drop_hint = Some((track_id, after));
                    }
                }
                PayloadHoverPhase::Leave => {
                    if state
                        .queue_drop_hint
                        .is_some_and(|(target, _)| target == track_id)
                    {
                        state.queue_drop_hint = None;
                    }
                }
            }
        })
        .on_payload_drop(
            move |state: &mut State, payload: &DragPayload, point: PointerEvent, _tx: &mut Tx| {
                if let Some(drag) = payload.downcast_ref::<QueueDrag>() {
                    state.drop_queue_entry(drag.track_id, track_id, drop_after_row(point.y));
                }
            },
        )
        .child(
            text(format!("{}", index + 1))
                .font(k.tiny())
                .color(k.dim)
                .w(14.0),
        )
        .child(artwork)
        .child(info)
        .child(metadata)
        .child(
            el().key(format!("queue-remove-{index}"))
                .role("button")
                .label(format!("Remove track {track_id} from the Queue"))
                .size(20.0, 20.0)
                .radius(3.0)
                .center()
                .on_press(move |state: &mut State| state.remove_queue_entry(index))
                .child(text("✕").font(TextStyle::new(10.0, 500.0)).color(k.dim)),
        )
}

fn drop_after_row(y: f32) -> bool {
    y >= QUEUE_ROW_HEIGHT * 0.5
}

fn crate_dialog_overlay(k: &Kit, state: &State) -> Option<El> {
    let dialog = state.crate_dialog.as_ref()?;
    let k = *k;
    let crate_name = |crate_id: usize| {
        state
            .library
            .crates
            .iter()
            .find(|crate_record| crate_record.crate_id == crate_id)
            .map(|crate_record| crate_record.name.clone())
            .unwrap_or_else(|| format!("Crate {crate_id}"))
    };
    let (title, body, confirm_label, danger, needs_name, can_confirm) = match dialog {
        CrateDialog::Create { track_ids } => {
            let body = if track_ids.is_empty() {
                "Create an empty crate.".to_string()
            } else {
                format!(
                    "Create a crate from {} selected track{}.",
                    track_ids.len(),
                    if track_ids.len() == 1 { "" } else { "s" }
                )
            };
            (
                "New crate".to_string(),
                body,
                "Create",
                false,
                true,
                !state.dialog_name.text.trim().is_empty(),
            )
        }
        CrateDialog::Rename { crate_id } => (
            "Rename crate".to_string(),
            format!("Rename “{}”.", crate_name(*crate_id)),
            "Rename",
            false,
            true,
            !state.dialog_name.text.trim().is_empty(),
        ),
        CrateDialog::Delete { crate_id } => (
            "Delete crate".to_string(),
            format!(
                "Delete “{}”? Tracks stay in the Library.",
                crate_name(*crate_id)
            ),
            "Delete",
            true,
            false,
            true,
        ),
    };
    let mut panel = col()
        .key("crate-dialog")
        .role("dialog")
        .label(title.clone())
        .modal(true, |state: &mut State| state.cancel_crate_dialog())
        .w(320.0)
        .px(16.0)
        .py(14.0)
        .gap(10.0)
        .radius(5.0)
        .fill(k.panel)
        .border(1.0, k.border)
        .child(
            text(title)
                .key("crate-dialog-title")
                .font(TextStyle::new(14.0, 600.0))
                .color(k.text),
        )
        .child(
            text(body)
                .key("crate-dialog-body")
                .font(k.small())
                .color(k.muted)
                .wrap(),
        );
    if needs_name {
        panel = panel.child(
            text_input(&state.dialog_name, TextStyle::new(12.0, 400.0))
                .key("crate-name-input")
                .role("textbox")
                .label("Crate name")
                .single_line()
                .h(30.0)
                .w_full()
                .px(8.0)
                .align_y(Align::Center)
                .radius(3.0)
                .fill(k.panel_deep)
                .border(1.0, k.border)
                .color(k.text)
                .placeholder("Crate name", k.dim)
                .autofocus()
                .on_edit(|state: &mut State| &mut state.dialog_name)
                .on_submit(|state: &mut State, _| state.confirm_crate_dialog()),
        );
    }
    let cancel = button_placeholder(k, "crate-dialog-cancel", "Cancel", false, false, true)
        .on_press(|state: &mut State, _tx: &mut Tx| state.cancel_crate_dialog());
    let mut confirm = button_placeholder(
        k,
        "crate-dialog-confirm",
        confirm_label,
        !danger,
        danger,
        can_confirm,
    );
    if can_confirm {
        confirm = confirm.on_press(|state: &mut State, _tx: &mut Tx| state.confirm_crate_dialog());
    }
    panel = panel.child(
        row()
            .w_full()
            .justify_end()
            .gap(6.0)
            .child(cancel)
            .child(confirm),
    );
    Some(modal_scrim("crate-dialog-scrim", panel))
}

fn ordering_dialog_overlay(k: &Kit, state: &State) -> El {
    let k = *k;
    let phase = state.ordering_progress_phase.clamp(0.0, 1.0);
    let progress = row()
        .key("ordering-progress")
        .role("progressbar")
        .label("Ordering the queue")
        .w_full()
        .h(6.0)
        .radius(3.0)
        .fill(k.track)
        .child(
            el().key("ordering-progress-chunk")
                .absolute_frac(phase * 0.72, 0.0)
                .w_frac(0.28)
                .h(6.0)
                .radius(3.0)
                .fill(k.accent),
        );
    let cancel = button_placeholder(k, "ordering-cancel", "Cancel", false, false, true)
        .on_press(|state: &mut State, _tx: &mut Tx| state.cancel_start_ordering());
    let panel = col()
        .key("ordering-dialog")
        .role("dialog")
        .label("Ordering the queue…")
        .modal(true, |state: &mut State| state.cancel_start_ordering())
        .w(360.0)
        .px(16.0)
        .py(14.0)
        .gap(10.0)
        .radius(5.0)
        .fill(k.panel)
        .border(1.0, k.border)
        .child(
            text("Ordering the queue…")
                .key("ordering-dialog-title")
                .font(TextStyle::new(14.0, 600.0))
                .color(k.text),
        )
        .child(
            text("Energy aware ordering needs to finish before playback can start.")
                .key("ordering-dialog-body")
                .font(k.small())
                .color(k.muted)
                .wrap(),
        )
        .child(progress)
        .child(row().w_full().justify_end().child(cancel));
    modal_scrim("ordering-dialog-scrim", panel)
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
        (k.danger, k.danger_border, Color::WHITE)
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

fn track_facts(k: Kit, key: &str, features: &TrackFeatures) -> El {
    row()
        .key(format!("{key}-facts"))
        .items_center()
        .gap(5.0)
        .child(
            text(format_bpm(features.bpm))
                .key(format!("{key}-bpm"))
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
            .key(format!("{key}-key"))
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

fn format_total_time(seconds: f64) -> String {
    let total = if seconds.is_finite() {
        seconds.max(0.0).round() as u64
    } else {
        0
    };
    if total >= 3600 {
        format!("{}:{:02}:{:02}", total / 3600, (total / 60) % 60, total % 60)
    } else {
        format!("{}:{:02}", total / 60, total % 60)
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
    let Some(seconds) = seconds.filter(|seconds| seconds.is_finite() && *seconds > 0.0) else {
        return "Off".to_string();
    };
    if seconds < 60.0 {
        return format!("{} s", format_trimmed(seconds, 2));
    }
    let minutes = seconds / 60.0;
    if minutes < 60.0 {
        return format!("{} min", format_trimmed(minutes, 2));
    }
    let rounded = minutes.round() as u64;
    if rounded % 60 == 0 {
        format!("{} h", rounded / 60)
    } else if rounded % 30 == 0 {
        format!("{:.1} h", rounded as f64 / 60.0)
    } else {
        format!("{rounded} min")
    }
}

fn format_trimmed(value: f64, decimals: usize) -> String {
    let text = format!("{value:.decimals$}");
    text.trim_end_matches('0').trim_end_matches('.').to_string()
}

fn format_remaining(seconds: f64) -> String {
    format!("-{}", format_time(seconds))
}

fn format_clock(seconds: Option<f64>) -> String {
    let Some(seconds) = seconds.filter(|seconds| seconds.is_finite()) else {
        return "—".to_string();
    };
    let total = seconds.max(0.0).round() as u64;
    format!(
        "{}:{:02}:{:02}",
        total / 3600,
        (total / 60) % 60,
        total % 60
    )
}

fn format_planned_remaining(seconds: Option<f64>) -> String {
    format_clock(seconds)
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::brain::BrainEvent;
    use crate::fixtures::scene_state;
    use autodj_protocol::PreloadLock;
    use rune::{Env, Key, KeyEvent, Mods, PhysicalInput};

    #[test]
    fn view_applies_ui_zoom() {
        let mut state = scene_state("playing");
        state.ui_zoom = 1.3;
        let mut rt =
            rune::Runtime::new(state, view, (1646.0, 960.0), Env::new(true, 1.0));
        rt.frame(0.0);
        assert!((rt.zoom() - 1.3).abs() < 0.001);
    }

    fn render(state: State) -> rune::Runtime<State> {
        let mut rt = rune::Runtime::new(state, view, (1280.0, 800.0), Env::new(true, 1.0));
        rt.frame(0.0);
        rt
    }

    fn render_with_poll(state: State) -> rune::Runtime<State> {
        let app = crate::app::build().init(move || state);
        let mut rt = app.headless_runtime((1280.0, 800.0), Env::new(true, 1.0));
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

    fn element_by_key(rt: &rune::Runtime<State>, key: &str) -> rune::ElementInfo {
        rt.elements()
            .into_iter()
            .find(|element| element.key.as_deref() == Some(key) && !element.exiting)
            .unwrap_or_else(|| panic!("missing element {key}"))
    }

    fn relative_x(rt: &rune::Runtime<State>, wrapper_key: &str, child_key: &str) -> f32 {
        let wrapper = element_by_key(rt, wrapper_key).rect;
        let child = element_by_key(rt, child_key).rect;
        assert!(wrapper[2] > 0.0, "{wrapper_key} has zero width");
        (child[0] - wrapper[0]) / wrapper[2]
    }

    fn relative_width(rt: &rune::Runtime<State>, wrapper_key: &str, child_key: &str) -> f32 {
        let wrapper = element_by_key(rt, wrapper_key).rect;
        let child = element_by_key(rt, child_key).rect;
        assert!(wrapper[2] > 0.0, "{wrapper_key} has zero width");
        child[2] / wrapper[2]
    }

    fn click_at(rt: &mut rune::Runtime<State>, at: (f32, f32), mods: Mods) {
        rt.physical_input(PhysicalInput::Modifiers(mods));
        rt.pointer_move(at.0, at.1);
        rt.pointer_down(at.0, at.1);
        rt.pointer_up(at.0, at.1);
        rt.frame(1.0 / 60.0);
        rt.physical_input(PhysicalInput::Modifiers(Mods::NONE));
    }

    fn click_key(rt: &mut rune::Runtime<State>, key: &str, mods: Mods) {
        let (x, y) = rt
            .find(key)
            .unwrap_or_else(|| panic!("missing element {key}"));
        click_at(rt, (x, y), mods);
    }

    fn assert_shell_regions(rt: &rune::Runtime<State>) {
        for key in [
            "top-bar",
            "waveform-area",
            "deck-left",
            "deck-right",
            "transport-row",
            "bottom-columns",
            "library-rail",
            "song-list",
            "queue-panel",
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

    fn overflowing_lists_state(queue_len: usize) -> State {
        let mut state = scene_state("idle");
        let base_track = state.library.tracks[0].clone();
        state.library.tracks = (0..80)
            .map(|i| LibraryTrack {
                track_id: 1_000_000 + i,
                title: format!("Track {i}"),
                ..base_track.clone()
            })
            .collect();
        state.library.crates = (0..30)
            .map(|i| Crate {
                crate_id: 100 + i,
                name: format!("Crate {i}"),
                track_ids: Vec::new(),
            })
            .collect();
        let mut snapshot = state.snapshot.clone();
        snapshot.queue = (0..queue_len).map(|i| 2_000_000 + i).collect();
        state.snapshot = snapshot;
        state
    }

    #[test]
    fn overflowing_panels_stay_within_window_and_show_scroll_thumbs() {
        let baseline = render(scene_state("idle"));
        for thumb in ["crate-list-scroll-thumb", "song-rows-scroll-thumb"] {
            if let Some((rect, _)) = baseline.presented(thumb) {
                assert!(
                    rect[2] == 0.0 || rect[3] == 0.0,
                    "{thumb} should hide when content fits: {rect:?}"
                );
            }
        }
        let mut rt = render(overflowing_lists_state(40));
        for key in ["library-rail", "song-list", "queue-panel"] {
            let (base, _) = baseline.presented(key).expect("baseline panel rect");
            let (rect, _) = rt.presented(key).expect("overflow panel rect");
            assert!(
                (rect[1] + rect[3] - (base[1] + base[3])).abs() < 1.0,
                "{key} stretched: {rect:?} vs baseline {base:?}"
            );
            assert!(
                rect[1] + rect[3] <= 800.0,
                "{key} leaves the window: {rect:?}"
            );
        }
        for (thumb, viewport) in [
            ("crate-list-scroll-thumb", "crate-list"),
            ("song-rows-scroll-thumb", "song-rows"),
            ("queue-rows-scroll-thumb", "queue-rows"),
        ] {
            let (thumb_rect, _) = rt
                .presented(thumb)
                .unwrap_or_else(|| panic!("{thumb} missing"));
            let (view_rect, _) = rt
                .presented(viewport)
                .unwrap_or_else(|| panic!("{viewport} missing"));
            assert!(
                thumb_rect[2] > 0.0 && thumb_rect[3] > 0.0,
                "{thumb} hidden: {thumb_rect:?}"
            );
            assert!(
                thumb_rect[1] >= view_rect[1] - 0.5
                    && thumb_rect[1] + thumb_rect[3] <= view_rect[1] + view_rect[3] + 0.5,
                "{thumb} outside {viewport}: {thumb_rect:?} vs {view_rect:?}"
            );
        }
        let (before, _) = rt.presented("song-rows-scroll-thumb").unwrap();
        let (view, _) = rt.presented("song-rows").unwrap();
        rt.wheel(view[0] + view[2] / 2.0, view[1] + view[3] / 2.0, -200.0);
        for _ in 0..30 {
            rt.frame(1.0 / 60.0);
        }
        let (after, _) = rt.presented("song-rows-scroll-thumb").unwrap();
        assert!(
            after[1] > before[1],
            "thumb did not follow scroll: {before:?} -> {after:?}"
        );
        let thumb_x = after[0] + after[2] / 2.0;
        let thumb_y = after[1] + after[3] / 2.0;
        rt.pointer_move(thumb_x, thumb_y);
        rt.pointer_down(thumb_x, thumb_y);
        rt.frame(1.0 / 60.0);
        rt.pointer_move(thumb_x, thumb_y + 30.0);
        rt.frame(1.0 / 60.0);
        rt.pointer_up(thumb_x, thumb_y + 30.0);
        rt.frame(1.0 / 60.0);
        let (dragged, _) = rt.presented("song-rows-scroll-thumb").unwrap();
        assert!(
            dragged[1] > after[1],
            "thumb drag did not scroll: {after:?} -> {dragged:?}"
        );

        let mut crate_state = overflowing_lists_state(0);
        let crate_id = crate_state.library.crates[0].crate_id;
        crate_state.library.crates[0].track_ids = crate_state
            .library
            .tracks
            .iter()
            .map(|track| track.track_id)
            .collect();
        crate_state.library_view = LibraryView::Crate(crate_id);
        let mut crate_rt = render(crate_state);
        let (before, _) = crate_rt.presented("song-rows-scroll-thumb").unwrap();
        let (view, _) = crate_rt.presented("song-rows").unwrap();
        crate_rt.wheel(view[0] + view[2] / 2.0, view[1] + view[3] / 2.0, -200.0);
        for _ in 0..30 {
            crate_rt.frame(1.0 / 60.0);
        }
        let (after, _) = crate_rt.presented("song-rows-scroll-thumb").unwrap();
        assert!(
            after[1] > before[1],
            "crate-view thumb did not follow scroll: {before:?} -> {after:?}"
        );
    }

    #[test]
    fn queue_controls_disable_unanalysed_and_queued_tracks() {
        let rt = render(scene_state("playing"));
        let elements = rt.elements();
        let by_key = |key: &str| {
            elements
                .iter()
                .find(|element| element.key.as_deref() == Some(key))
                .unwrap_or_else(|| panic!("missing {key}"))
        };
        let unanalysed = by_key("queue-track-1000002");
        assert!(unanalysed.disabled, "failed track queue button must be disabled");
        assert_eq!(
            unanalysed.label.as_deref(),
            Some("Songs need to be analysed before they can be added to the queue")
        );
        let queued = by_key("queue-track-1000001");
        assert!(queued.disabled, "queued track queue button must be disabled");
        assert_eq!(queued.label.as_deref(), Some("Already in the Queue"));
        let available = by_key("queue-track-1000000");
        assert!(!available.disabled, "analysed unqueued track must be queueable");
        assert!(has_key(&rt, "queue-remove-0"));
        assert!(has_key(&rt, "queue-count"));
        let texts = all_text(&rt);
        assert!(
            texts.contains("3:00 · 1 track"),
            "queue total duration and count missing: {texts}"
        );
    }

    #[test]
    fn queue_badge_and_order_control_reflect_ordered_state() {
        let idle = render(scene_state("idle"));
        let badge = idle
            .elements()
            .into_iter()
            .find(|element| element.key.as_deref() == Some("queue-order-badge"))
            .expect("idle badge");
        assert_eq!(badge.label.as_deref(), Some("Queue unordered"));
        assert!(all_text(&idle).contains("Unordered"));
        let button = idle
            .elements()
            .into_iter()
            .find(|element| element.key.as_deref() == Some("order-queue"))
            .expect("idle order button");
        assert!(button.disabled, "Order queue needs at least two tracks");
        assert_eq!(button.label.as_deref(), Some("Order queue"));

        let unordered = render(scene_state("unordered"));
        assert!(all_text(&unordered).contains("Unordered"));
        let button = unordered
            .elements()
            .into_iter()
            .find(|element| element.key.as_deref() == Some("order-queue"))
            .expect("unordered order button");
        assert!(!button.disabled);

        let ordered = render(scene_state("ordered"));
        assert!(all_text(&ordered).contains("Ordered"));
        let badge = ordered
            .elements()
            .into_iter()
            .find(|element| element.key.as_deref() == Some("queue-order-badge"))
            .expect("ordered badge");
        assert_eq!(badge.label.as_deref(), Some("Queue ordered"));
        let button = ordered
            .elements()
            .into_iter()
            .find(|element| element.key.as_deref() == Some("order-queue"))
            .expect("ordered order button");
        assert!(!button.disabled);

        let mut unanalysed = scene_state("unordered");
        unanalysed.snapshot.queue = vec![1_000_002, 1_000_003];
        let rt = render(unanalysed);
        let button = rt
            .elements()
            .into_iter()
            .find(|element| element.key.as_deref() == Some("order-queue"))
            .expect("unanalysed order button");
        assert!(
            button.disabled,
            "Order queue needs at least two analysed queued tracks"
        );
    }

    #[test]
    fn queue_panel_explains_when_one_track_is_not_enough_to_start() {
        let mut state = scene_state("unordered");
        state.snapshot.queue = vec![1_000_001];
        let rt = render(state);
        assert!(!has_key(&rt, "queue-empty"));
        assert!(has_key(&rt, "queue-needs-more"));
        let texts = all_text(&rt);
        assert!(texts.contains("Not enough tracks to start"), "texts: {texts}");
        assert!(
            texts.contains("Add at least two analysed tracks to the Queue to start Automix"),
            "texts: {texts}"
        );

        let rt = render(scene_state("unordered"));
        assert!(!has_key(&rt, "queue-needs-more"));
    }

    #[test]
    fn crate_view_offers_queue_crate_action() {
        let mut state = scene_state("idle");
        state.library_view = LibraryView::Crate(7);
        let rt = render(state);
        assert!(has_key(&rt, "queue-crate"));
        let start = rt
            .elements()
            .into_iter()
            .find(|element| element.key.as_deref() == Some("transport-start-stop"))
            .expect("start button");
        assert!(!start.disabled, "Start should be available while stopped");
    }

    #[test]
    fn idle_fixture_renders_shell_without_top_connection_badge() {
        let rt = render(scene_state("idle"));
        assert_shell_regions(&rt);
        let texts = all_text(&rt);
        assert!(texts.contains("autodj"), "wordmark missing: {texts}");
        for key in ["connection-status", "playback-state", "preload-lock"] {
            assert!(!has_key(&rt, key), "{key} should be removed from the shell");
        }
        assert!(!texts.contains("Connected"), "connection badge should be gone: {texts}");
        assert!(!texts.contains("Preload lock"), "preload badge should be gone: {texts}");
        assert!(!texts.contains("Stopped"), "playback state should be gone: {texts}");
        assert!(!texts.contains("Playing"), "playback state should be gone: {texts}");
        assert!(
            texts.contains("Queue is empty"),
            "queue empty state missing"
        );
        assert!(
            texts.contains("0 warnings · 0 errors"),
            "diagnostics summary missing"
        );
        assert!(has_key(&rt, "transport-runout"), "remaining queue time should stay visible");
        assert!(!has_key(&rt, "transition-status"));
        assert!(!has_key(&rt, "error-screen"));
    }

    fn deck_time(rt: &rune::Runtime<State>, key: &str) -> String {
        rt.elements()
            .into_iter()
            .find(|element| element.key.as_deref() == Some(key))
            .and_then(|element| element.text)
            .unwrap_or_else(|| panic!("{key} missing"))
    }

    #[test]
    fn playing_deck_cards_show_live_remaining_and_next_duration() {
        let rt = render(scene_state("playing"));
        assert_eq!(deck_time(&rt, "deck-left-time"), "-0:28");
        assert_eq!(
            deck_time(&rt, "deck-right-time"),
            "-3:00",
            "an armed transition maps the next deck remaining time from Mix in"
        );
        let phrase = render(scene_state("phrase"));
        assert_eq!(deck_time(&phrase, "deck-left-time"), "-0:28");
        assert_eq!(deck_time(&phrase, "deck-right-time"), "-2:52");
        let overview = render(scene_state("overview"));
        assert_eq!(deck_time(&overview, "deck-right-time"), "3:00");
    }

    #[test]
    fn stopped_deck_card_shows_full_duration_without_live_position() {
        let rt = render(scene_state("analysing"));
        let time = rt
            .elements()
            .into_iter()
            .find(|element| element.key.as_deref() == Some("deck-left-time"))
            .and_then(|element| element.text)
            .expect("deck current time");
        assert_eq!(time, "3:00", "the queued opener is previewed while stopped");
        let mut stopped = scene_state("ordered");
        stopped.snapshot.current_track_id = Some(1_000_000);
        let rt = render(stopped);
        let time = rt
            .elements()
            .into_iter()
            .find(|element| element.key.as_deref() == Some("deck-left-time"))
            .and_then(|element| element.text)
            .expect("deck current time");
        assert_eq!(time, "0:40");
    }

    #[test]
    fn stopped_queue_previews_the_first_two_tracks_in_the_deck_cards() {
        let rt = render(scene_state("ordered"));
        assert_eq!(
            element_by_key(&rt, "deck-left-title").text.as_deref(),
            Some("Track 1000001")
        );
        assert_eq!(deck_time(&rt, "deck-left-time"), "3:00");
        assert_eq!(
            element_by_key(&rt, "deck-right-title").text.as_deref(),
            Some("Track 1000000 — artist-a")
        );
        assert_eq!(deck_time(&rt, "deck-right-time"), "0:40");
        assert!(has_key(&rt, "deck-left-pending"));
        assert!(has_key(&rt, "deck-right-pending"));
    }

    #[test]
    fn cached_waveforms_replace_the_pending_placeholder() {
        let rt = render(scene_state("playing"));
        assert!(has_key(&rt, "waveform-crossover"));
        assert!(!has_key(&rt, "waveform-current"));
        assert!(!has_key(&rt, "waveform-next"));
        for key in [
            "waveform-outgoing-pending",
            "waveform-incoming-pending",
            "deck-left-pending",
            "deck-right-pending",
        ] {
            assert!(
                !has_key(&rt, key),
                "cached waveform should replace {key}"
            );
        }
        for key in [
            "waveform-crossover-waveform",
            "deck-left-waveform",
            "deck-right-waveform",
        ] {
            assert!(has_key(&rt, key), "missing rendered waveform {key}");
        }
        let pending = all_text(&rt)
            .lines()
            .filter(|line| *line == "Waveform pending")
            .count();
        assert_eq!(pending, 0, "cached summaries should leave no placeholder");
    }

    #[test]
    fn queue_rows_render_cached_cover_art_with_placeholder_fallback() {
        let rt = render(scene_state("playing"));
        assert!(has_key(&rt, "queue-art-placeholder-0"));
        assert!(!has_key(&rt, "queue-art-image-0"));

        let mut state = scene_state("playing");
        state.art.insert(
            1_000_001,
            Some(Pixels::from_rgba(
                2,
                2,
                vec![
                    255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255,
                ],
            )),
        );
        let rt = render(state);
        assert!(has_key(&rt, "queue-art-image-0"));
        assert!(!has_key(&rt, "queue-art-placeholder-0"));
    }

    fn finished_pair_snapshot(old: &SessionSnapshot) -> SessionSnapshot {
        let mut advanced = old.clone();
        advanced.current_track_id = Some(1_000_001);
        advanced.next_track_id = Some(1_000_002);
        advanced.queue = vec![1_000_002];
        let mut third = old
            .track_features
            .iter()
            .find(|features| features.track_id == 1_000_001)
            .unwrap()
            .clone();
        third.track_id = 1_000_002;
        advanced.track_features.push(third);
        let mut next_transition = old.transition.clone().unwrap();
        next_transition.from_track_id = Some(1_000_001);
        next_transition.to_track_id = 1_000_002;
        next_transition.state = TransitionState::Armed;
        next_transition.mix_point = 60.0;
        next_transition.mix_end = 68.0;
        next_transition.in_point = 4.0;
        next_transition.in_end = 12.0;
        next_transition.progress = 0.0;
        advanced.transition = Some(next_transition);
        advanced
    }

    fn lingering_after_transition_finish() -> State {
        let mut state = scene_state("phrase");
        state.snapshot.transition.as_mut().unwrap().state = TransitionState::InProgress;
        let advanced = finished_pair_snapshot(&state.snapshot);
        state.apply_event(BrainEvent::Snapshot(advanced));
        state
    }

    #[test]
    fn finished_transition_lingers_old_pair_then_blends_to_the_next_pair() {
        let mut rt = render_with_poll(lingering_after_transition_finish());
        let texts = all_text(&rt);
        assert!(has_key(&rt, "waveform-crossover"));
        assert!(texts.contains("Track 1000000"), "old outgoing title: {texts}");
        assert!(has_key(&rt, "waveform-crossover-playhead"));

        rt.update(|state, tx| {
            assert!(state.apply_event(BrainEvent::Live(SessionLiveEvent {
                position: 30.0,
                runout_seconds: 0.0,
                planned_remaining_seconds: None,
                master_left: 0.0,
                master_right: 0.0,
            })));
            tx.instant();
        });
        rt.frame(1.0 / 60.0);
        assert!(has_key(&rt, "waveform-crossover"));
        assert!(all_text(&rt).contains("Track 1000000"));

        rt.update(|state, tx| {
            assert!(state.apply_event(BrainEvent::Live(SessionLiveEvent {
                position: 32.0,
                runout_seconds: 0.0,
                planned_remaining_seconds: None,
                master_left: 0.0,
                master_right: 0.0,
            })));
            tx.instant();
        });
        rt.frame(1.0 / 60.0);
        rt.frame(1.0 / 60.0);
        assert!(has_key(&rt, "waveform-blend"), "blend should start at the right edge");
        assert!(has_key(&rt, "prev-waveform-crossover"));
        assert!(has_key(&rt, "waveform-crossover"));
        assert!(has_key(&rt, "waveform-overlap-chip"));
        assert!(has_key(&rt, "prev-waveform-overlap-chip"));
        let blend = element_by_key(&rt, "waveform-blend").rect;
        let old = element_by_key(&rt, "prev-waveform-crossover").rect;
        let new = element_by_key(&rt, "waveform-crossover").rect;
        assert!((old[0] - blend[0]).abs() < 0.5 && (old[1] - blend[1]).abs() < 0.5);
        assert!((new[0] - blend[0]).abs() < 0.5 && (new[1] - blend[1]).abs() < 0.5);
        assert!((old[2] - new[2]).abs() < 0.5 && (old[3] - new[3]).abs() < 0.5);

        rt.frame(0.5);
        assert!(!has_key(&rt, "waveform-blend"));
        assert!(has_key(&rt, "waveform-crossover"));
        let texts = all_text(&rt);
        assert!(!texts.contains("Track 1000000"), "old pair gone: {texts}");
        assert!(texts.contains("Track 1000002"), "new pair shown: {texts}");
        assert!(has_key(&rt, "waveform-outgoing-mix-point"));
        assert_eq!(
            element_by_key(&rt, "waveform-outgoing-title").text.as_deref(),
            Some("Track 1000001")
        );
        assert_eq!(
            element_by_key(&rt, "waveform-incoming-title").text.as_deref(),
            Some("Track 1000002")
        );
        let outgoing_header = element_by_key(&rt, "waveform-outgoing-header").rect;
        let incoming_header = element_by_key(&rt, "waveform-incoming-header").rect;
        assert!(
            outgoing_header[1] > incoming_header[1],
            "the incoming song should stay in the lower lane as outgoing: {outgoing_header:?} / {incoming_header:?}"
        );
        assert!(
            element_by_key(&rt, "waveform-outgoing-mix-point").rect[1]
                > element_by_key(&rt, "waveform-incoming-mix-in").rect[1],
            "outgoing markers stay on the lower lane"
        );
        let current_card = element_by_key(&rt, "deck-right").rect;
        let next_card = element_by_key(&rt, "deck-left").rect;
        assert!(
            current_card[0] > next_card[0],
            "the incoming song should stay in the right card: {current_card:?} / {next_card:?}"
        );
        assert_eq!(
            element_by_key(&rt, "deck-right-title").text.as_deref(),
            Some("Track 1000001")
        );
        assert_eq!(
            element_by_key(&rt, "deck-left-title").text.as_deref(),
            Some("Track 1000002")
        );
        assert!(has_key(&rt, "deck-right-badge"));
        assert!(has_key(&rt, "deck-left-badge"));
    }

    #[test]
    fn incoming_deck_playhead_starts_at_mix_in_and_tracks_the_crossover() {
        let armed = render(scene_state("phrase"));
        assert!(has_key(&armed, "deck-left-playhead"));
        assert!(has_key(&armed, "deck-right-playhead"));
        let mix_in = relative_x(&armed, "deck-right-wave", "deck-right-playhead");
        let expected_mix_in = 8.0 / 180.0;
        assert!(
            (mix_in - expected_mix_in).abs() < 0.02,
            "armed incoming playhead at {mix_in}, expected {expected_mix_in}"
        );

        let mut state = scene_state("phrase");
        state.snapshot.transition.as_mut().unwrap().state = TransitionState::InProgress;
        state.live.as_mut().unwrap().position = 26.0;
        let rt = render(state);
        assert!(has_key(&rt, "deck-right-playhead"));
        let moved = relative_x(&rt, "deck-right-wave", "deck-right-playhead");
        let expected_moved = 14.0 / 180.0;
        assert!(
            (moved - expected_moved).abs() < 0.02,
            "moving incoming playhead at {moved}, expected {expected_moved}"
        );
        let outgoing = relative_x(&rt, "deck-left-wave", "deck-left-playhead");
        let expected_outgoing = 26.0 / 40.0;
        assert!(
            (outgoing - expected_outgoing).abs() < 0.02,
            "outgoing playhead at {outgoing}, expected {expected_outgoing}"
        );
    }

    #[test]
    fn transition_finish_keeps_the_incoming_deck_card_in_place() {
        let mut state = scene_state("phrase");
        state.snapshot.transition.as_mut().unwrap().state = TransitionState::InProgress;
        state.live.as_mut().unwrap().position = 28.0;
        let finished = finished_pair_snapshot(&state.snapshot);
        let mut rt = render_with_poll(state);
        let incoming_memo = element_by_key(&rt, "deck-right-waveform").memo.clone();
        assert!(incoming_memo.is_some(), "incoming waveform should be memoized");
        let playhead_before = relative_x(&rt, "deck-right-wave", "deck-right-playhead");
        let expected = 16.0 / 180.0;
        assert!(
            (playhead_before - expected).abs() < 0.02,
            "incoming playhead at crossover end: {playhead_before}, expected {expected}"
        );

        rt.update(|state, tx| {
            assert!(state.apply_event(BrainEvent::Snapshot(finished)));
            assert!(state.apply_event(BrainEvent::Live(SessionLiveEvent {
                position: 16.0,
                runout_seconds: 0.0,
                planned_remaining_seconds: None,
                master_left: 0.0,
                master_right: 0.0,
            })));
            tx.instant();
        });
        rt.frame(1.0 / 60.0);
        assert_eq!(
            element_by_key(&rt, "deck-right-waveform").memo,
            incoming_memo,
            "the incoming card waveform should not rebuild after the crossover"
        );
        let playhead_after = relative_x(&rt, "deck-right-wave", "deck-right-playhead");
        assert!(
            (playhead_after - playhead_before).abs() < 0.02,
            "incoming playhead should continue: {playhead_before} -> {playhead_after}"
        );
        assert_eq!(
            element_by_key(&rt, "deck-left-title").text.as_deref(),
            Some("Track 1000002")
        );
        assert!(
            has_key(&rt, "deck-left-pending"),
            "the outgoing lane should refresh for the new next track"
        );
        assert!(has_key(&rt, "deck-right-waveform"));
        assert!(!has_key(&rt, "deck-right-pending"));
    }

    #[test]
    fn overview_strips_keep_songs_in_their_lanes_after_transition_finish() {
        let mut state = scene_state("overview");
        let mut advanced = state.snapshot.clone();
        advanced.current_track_id = Some(1_000_001);
        advanced.next_track_id = Some(1_000_002);
        advanced.queue = vec![1_000_002];
        let mut third = advanced
            .track_features
            .iter()
            .find(|features| features.track_id == 1_000_001)
            .unwrap()
            .clone();
        third.track_id = 1_000_002;
        advanced.track_features.push(third);
        state.apply_event(BrainEvent::Snapshot(advanced));
        let rt = render(state);
        assert_eq!(
            element_by_key(&rt, "deck-right-title").text.as_deref(),
            Some("Track 1000001")
        );
        assert_eq!(
            element_by_key(&rt, "deck-left-title").text.as_deref(),
            Some("Track 1000002")
        );
        let current_card = element_by_key(&rt, "deck-right").rect;
        let next_card = element_by_key(&rt, "deck-left").rect;
        assert!(current_card[0] > next_card[0]);
        let current_strip = element_by_key(&rt, "waveform-current").rect;
        let next_strip = element_by_key(&rt, "waveform-next").rect;
        assert!(
            current_strip[1] > next_strip[1],
            "the current strip should stay in the lower lane: {current_strip:?} / {next_strip:?}"
        );
    }

    #[test]
    fn overview_scene_renders_strips_playhead_and_no_markers_without_a_transition() {
        let rt = render(scene_state("overview"));
        for key in [
            "waveform-current-waveform",
            "waveform-next-waveform",
            "deck-left-waveform",
            "deck-right-waveform",
            "waveform-current-playhead",
            "deck-left-playhead",
            "waveform-current-phrase-0",
            "waveform-next-phrase-0",
        ] {
            assert!(has_key(&rt, key), "missing {key}");
        }
        for key in [
            "waveform-current-mix-point",
            "waveform-current-mix-end",
            "waveform-next-mix-in",
            "waveform-next-overlap-end",
            "deck-left-mix-point",
            "deck-left-mix-end",
            "deck-right-mix-in",
            "deck-right-overlap-end",
            "waveform-current-mix-window",
            "waveform-next-mix-window",
            "deck-left-mix-window",
            "deck-right-mix-window",
        ] {
            assert!(!has_key(&rt, key), "unexpected transition overlay {key}");
        }
        assert!(!has_key(&rt, "waveform-next-playhead"));
        assert!(!has_key(&rt, "deck-right-playhead"));
        assert_eq!(
            all_text(&rt)
                .lines()
                .filter(|line| *line == "Waveform pending")
                .count(),
            0
        );
        let expected = 12.5 / 40.0;
        let overview = relative_x(&rt, "waveform-current-wave", "waveform-current-playhead");
        assert!(
            (overview - expected).abs() < 0.03,
            "overview playhead at {overview}, expected {expected}"
        );
        let mini = relative_x(&rt, "deck-left-wave", "deck-left-playhead");
        assert!(
            (mini - expected).abs() < 0.03,
            "mini playhead at {mini}, expected {expected}"
        );
        let wave = element_by_key(&rt, "waveform-current-wave").rect;
        let label = element_by_key(&rt, "waveform-current-phrase-0").rect;
        let phrase_px = wave[2] * (16.0 / 40.0);
        assert!(
            label[2] > 8.0 && label[2] < phrase_px,
            "phrase label should shrink to its text inside the phrase: {label:?} in {phrase_px}"
        );
        assert!(
            label[0] >= wave[0] - 0.5 && label[0] < wave[0] + wave[2] * 0.1,
            "phrase label should start with its phrase: {label:?} / {wave:?}"
        );
    }

    #[test]
    fn stale_transition_does_not_mark_or_map_the_wrong_pair() {
        for (from, to) in [(Some(999_999), 1_000_001), (Some(1_000_000), 999_999)] {
            let mut state = scene_state("overview");
            state.snapshot.transition = Some(TransitionStatus {
                from_track_id: from,
                to_track_id: to,
                mode: ArmMode::PhrasePlan,
                state: TransitionState::Armed,
                mix_point: 20.0,
                mix_end: 28.0,
                in_point: 8.0,
                in_end: 16.0,
                progress: 0.0,
                fallback_reason: None,
                warning: None,
            });
            let rt = render(state);
            assert!(!has_key(&rt, "waveform-crossover"));
            for key in [
                "waveform-current-mix-point",
                "waveform-current-mix-end",
                "waveform-next-mix-in",
                "waveform-next-overlap-end",
                "deck-left-mix-point",
                "deck-left-mix-end",
                "deck-right-mix-in",
                "deck-right-overlap-end",
            ] {
                assert!(!has_key(&rt, key), "stale transition marked {key}");
            }
            assert_eq!(deck_time(&rt, "deck-right-time"), "3:00");
        }
    }

    #[test]
    fn phrase_plan_scene_renders_aligned_crossover_preview_and_markers() {
        let rt = render(scene_state("phrase"));
        let kit = Kit::dark();
        assert!(has_key(&rt, "waveform-crossover"));
        assert!(!has_key(&rt, "waveform-current"));
        assert!(!has_key(&rt, "waveform-next"));
        for key in [
            "waveform-crossover-waveform",
            "waveform-outgoing-header",
            "waveform-incoming-header",
            "waveform-outgoing-title",
            "waveform-incoming-title",
            "waveform-outgoing-summary",
            "waveform-incoming-summary",
            "waveform-overlap-chip",
            "waveform-overlap-column",
            "waveform-crossover-playhead",
            "waveform-outgoing-phrase-0",
            "waveform-incoming-phrase-0",
        ] {
            assert!(has_key(&rt, key), "missing {key}");
        }
        let texts = all_text(&rt);
        for expected in [
            "Outgoing",
            "Incoming",
            "Track 1000000 — artist-a",
            "Track 1000001",
            "Mix out 0:20 · Mix end 0:28",
            "Mix in 0:08 · Overlap ends 0:16",
            "Overlap · 4 bars · 0:08",
        ] {
            assert!(texts.contains(expected), "missing {expected:?}: {texts}");
        }
        assert_eq!(
            element_by_key(&rt, "waveform-outgoing-summary").text.as_deref(),
            Some("Mix out 0:20 · Mix end 0:28")
        );
        assert_eq!(
            element_by_key(&rt, "waveform-incoming-summary").text.as_deref(),
            Some("Mix in 0:08 · Overlap ends 0:16")
        );
        let panel_rect = element_by_key(&rt, "waveform-crossover").rect;
        let outgoing_rect = element_by_key(&rt, "waveform-outgoing-header").rect;
        let incoming_rect = element_by_key(&rt, "waveform-incoming-header").rect;
        assert!(
            outgoing_rect[1] >= panel_rect[1] - 0.5
                && outgoing_rect[1] < incoming_rect[1]
                && incoming_rect[1] + incoming_rect[3] <= panel_rect[1] + panel_rect[3] + 0.5,
            "outgoing must sit above incoming: {outgoing_rect:?} / {incoming_rect:?} in {panel_rect:?}"
        );
        let chip_rect = element_by_key(&rt, "waveform-overlap-chip").rect;
        let chip_center = chip_rect[0] + chip_rect[2] * 0.5;
        let panel_center = panel_rect[0] + panel_rect[2] * 0.5;
        assert!(
            (chip_center - panel_center).abs() < 2.0,
            "overlap chip should be centred: {chip_center} vs {panel_center}"
        );
        let shade_start = relative_x(&rt, "waveform-crossover", "waveform-overlap-column");
        let shade_width = relative_width(&rt, "waveform-crossover", "waveform-overlap-column");
        assert!((shade_start - 0.4).abs() < 0.03, "shade start {shade_start}");
        assert!((shade_width - 0.2).abs() < 0.02, "shade width {shade_width}");

        let out_point = relative_x(&rt, "waveform-crossover", "waveform-outgoing-mix-point");
        let in_point = relative_x(&rt, "waveform-crossover", "waveform-incoming-mix-in");
        let out_end = relative_x(&rt, "waveform-crossover", "waveform-outgoing-mix-end");
        let in_end = relative_x(&rt, "waveform-crossover", "waveform-incoming-overlap-end");
        assert!((out_point - 0.4).abs() < 0.03, "outgoing mix point {out_point}");
        assert!((out_end - 0.6).abs() < 0.03, "outgoing mix end {out_end}");
        assert!(
            (out_point - in_point).abs() < 0.005,
            "outgoing Mix point {out_point} should align with incoming Mix in {in_point}"
        );
        assert!(
            (out_end - in_end).abs() < 0.005,
            "outgoing Mix end {out_end} should align with incoming overlap end {in_end}"
        );
        for (key, color) in [
            ("waveform-outgoing-mix-point", kit.accent_strong),
            ("waveform-outgoing-mix-end", kit.teal),
            ("waveform-incoming-mix-in", kit.accent_strong),
            ("waveform-incoming-overlap-end", kit.teal),
        ] {
            assert_eq!(element_by_key(&rt, key).fill, color, "{key} colour");
        }
        let playhead = relative_x(&rt, "waveform-crossover", "waveform-crossover-playhead");
        let expected_playhead = ((12.5 - 4.0) / 40.0) as f32;
        assert!(
            (playhead - expected_playhead).abs() < 0.03,
            "crossover playhead {playhead}, expected {expected_playhead}"
        );

        for (prefix, markers) in [
            (
                "deck-left",
                [
                    ("mix-point", 20.0, kit.accent_strong),
                    ("mix-end", 28.0, kit.teal),
                ],
            ),
            (
                "deck-right",
                [
                    ("mix-in", 8.0, kit.accent_strong),
                    ("overlap-end", 16.0, kit.teal),
                ],
            ),
        ] {
            let duration = if prefix == "deck-left" { 40.0 } else { 180.0 };
            for (suffix, seconds, color) in markers {
                let key = format!("{prefix}-{suffix}");
                let element = element_by_key(&rt, &key);
                assert_eq!(element.fill, color, "{key} colour");
                let frac = relative_x(&rt, &format!("{prefix}-wave"), &key);
                let expected = (seconds / duration) as f32;
                assert!(
                    (frac - expected).abs() < 0.03,
                    "{key} at {frac}, expected {expected}"
                );
            }
            assert!(!has_key(&rt, &format!("{prefix}-mix-window")));
        }
    }

    #[test]
    fn default_fade_scene_shades_crossover_and_deck_windows_amber() {
        let rt = render(scene_state("fade"));
        let kit = Kit::dark();
        assert!(has_key(&rt, "waveform-crossover"));
        let texts = all_text(&rt);
        for expected in [
            "Fade out 0:30 · Fade end 0:32",
            "Fade in 0:00 · Overlap ends 0:02",
            "Default fade · 0:02",
        ] {
            assert!(texts.contains(expected), "missing {expected:?}: {texts}");
        }
        let shade_start = relative_x(&rt, "waveform-crossover", "waveform-overlap-column");
        let shade_width = relative_width(&rt, "waveform-crossover", "waveform-overlap-column");
        let expected_start = (16.0 / 34.0) as f32;
        let expected_width = (2.0 / 34.0) as f32;
        assert!(
            (shade_start - expected_start).abs() < 0.03,
            "fade shade start {shade_start}"
        );
        assert!(
            (shade_width - expected_width).abs() < 0.02,
            "fade shade width {shade_width}"
        );
        for key in [
            "waveform-outgoing-mix-point",
            "waveform-outgoing-mix-end",
            "waveform-incoming-mix-in",
            "waveform-incoming-overlap-end",
        ] {
            assert_eq!(element_by_key(&rt, key).fill, kit.amber, "{key}");
        }
        assert!(
            !has_key(&rt, "waveform-crossover-playhead"),
            "playhead should hide outside the zoomed window"
        );

        for suffix in ["mix-point", "mix-end"] {
            let key = format!("deck-left-{suffix}");
            assert_eq!(element_by_key(&rt, &key).fill, kit.amber, "{key}");
        }
        let window_key = "deck-left-mix-window";
        let window = element_by_key(&rt, window_key);
        assert!((window.fill.a - 0.13).abs() < 0.001, "{window_key} alpha");
        assert!((window.fill.r - kit.amber.r).abs() < 0.001, "{window_key} hue");
        let start = relative_x(&rt, "deck-left-wave", window_key);
        let width = relative_width(&rt, "deck-left-wave", window_key);
        assert!((start - 0.75).abs() < 0.03, "{window_key} start {start}");
        assert!((width - 0.05).abs() < 0.01, "{window_key} width {width}");

        for suffix in ["mix-in", "overlap-end"] {
            let key = format!("deck-right-{suffix}");
            assert_eq!(element_by_key(&rt, &key).fill, kit.amber, "{key}");
        }
        let next_window_key = "deck-right-mix-window";
        let next_window = element_by_key(&rt, next_window_key);
        assert!((next_window.fill.a - 0.13).abs() < 0.001, "{next_window_key} alpha");
        let next_start = relative_x(&rt, "deck-right-wave", next_window_key);
        let next_width = relative_width(&rt, "deck-right-wave", next_window_key);
        assert!(next_start.abs() < 0.01, "{next_window_key} start {next_start}");
        let expected_next_width = (2.0 / 180.0) as f32;
        assert!(
            (next_width - expected_next_width).abs() < 0.02,
            "{next_window_key} width {next_width}, expected {expected_next_width}"
        );
    }

    #[test]
    fn live_playhead_updates_do_not_rebuild_waveform_geometry() {
        let mut rt = render(scene_state("overview"));
        let keys = [
            "waveform-current-waveform",
            "waveform-next-waveform",
            "deck-left-waveform",
            "deck-right-waveform",
        ];
        let before: Vec<_> = keys
            .iter()
            .map(|key| element_by_key(&rt, key).memo.clone())
            .collect();
        assert!(
            before.iter().all(Option::is_some),
            "waveform shapes should be memoized: {before:?}"
        );
        let first_x = element_by_key(&rt, "waveform-current-playhead").rect[0];
        rt.update(|state, tx| {
            let mut live = state.live.clone().expect("live event");
            live.position = 30.0;
            state.live = Some(live);
            tx.instant();
        });
        rt.frame(1.0 / 60.0);
        let moved_x = element_by_key(&rt, "waveform-current-playhead").rect[0];
        assert!(
            moved_x > first_x + 10.0,
            "playhead should move right: {first_x} -> {moved_x}"
        );
        for (key, expected) in keys.iter().zip(before) {
            assert_eq!(
                element_by_key(&rt, key).memo,
                expected,
                "{key} geometry should stay memoized across live playhead updates"
            );
        }
    }

    #[test]
    fn live_playhead_updates_do_not_rebuild_crossover_geometry() {
        let mut rt = render(scene_state("phrase"));
        let keys = [
            "waveform-crossover-waveform",
            "deck-left-waveform",
            "deck-right-waveform",
        ];
        let before: Vec<_> = keys
            .iter()
            .map(|key| element_by_key(&rt, key).memo.clone())
            .collect();
        assert!(
            before.iter().all(Option::is_some),
            "crossover shapes should be memoized: {before:?}"
        );
        let first_x = element_by_key(&rt, "waveform-crossover-playhead").rect[0];
        rt.update(|state, tx| {
            let mut live = state.live.clone().expect("live event");
            live.position = 30.0;
            state.live = Some(live);
            tx.instant();
        });
        rt.frame(1.0 / 60.0);
        let moved_x = element_by_key(&rt, "waveform-crossover-playhead").rect[0];
        assert!(
            moved_x > first_x + 10.0,
            "crossover playhead should move right: {first_x} -> {moved_x}"
        );
        for (key, expected) in keys.iter().zip(before) {
            assert_eq!(
                element_by_key(&rt, key).memo,
                expected,
                "{key} geometry should stay memoized across live playhead updates"
            );
        }
    }

    #[test]
    fn armed_preview_without_summaries_keeps_chip_markers_and_placeholders() {
        let rt = render(scene_state("phrase-pending"));
        assert!(has_key(&rt, "waveform-crossover"));
        assert!(!has_key(&rt, "waveform-crossover-waveform"));
        for key in [
            "waveform-outgoing-pending",
            "waveform-incoming-pending",
            "waveform-outgoing-mix-point",
            "waveform-incoming-mix-in",
            "waveform-overlap-column",
            "waveform-overlap-chip",
        ] {
            assert!(has_key(&rt, key), "missing {key}");
        }
        let texts = all_text(&rt);
        assert!(
            texts.contains("Overlap · 4 bars · 0:08"),
            "texts: {texts}"
        );
        assert_eq!(
            texts
                .lines()
                .filter(|line| *line == "Waveform pending")
                .count(),
            4,
            "both crossover lanes and deck cards should show pending placeholders"
        );
    }

    #[test]
    fn waveform_scenes_fit_both_target_window_sizes() {
        for scene in ["overview", "phrase", "phrase-pending", "fade"] {
            for size in [(1280.0f32, 800.0f32), (1100.0, 720.0)] {
                let mut rt = rune::Runtime::new(
                    scene_state(scene),
                    view,
                    size,
                    Env::new(true, 1.0),
                );
                rt.frame(0.0);
                let mut keys = vec![
                    "waveform-area",
                    "deck-left",
                    "deck-right",
                    "transport-row",
                    "bottom-columns",
                ];
                if scene != "overview" {
                    keys.push("waveform-crossover");
                    keys.push("waveform-overlap-chip");
                }
                for key in keys {
                    let (rect, _) = rt
                        .presented(key)
                        .unwrap_or_else(|| panic!("{scene} {size:?}: missing {key}"));
                    assert!(
                        rect[0] >= -0.5
                            && rect[1] >= -0.5
                            && rect[0] + rect[2] <= size.0 + 0.5
                            && rect[1] + rect[3] <= size.1 + 0.5,
                        "{scene} {size:?} {key} out of window: {rect:?}"
                    );
                    assert!(
                        rect[2] > 0.0 && rect[3] > 0.0,
                        "{scene} {size:?} {key} has zero size: {rect:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn missing_track_features_keep_the_waveform_placeholder() {
        let mut state = scene_state("overview");
        state.snapshot.track_features.clear();
        let rt = render(state);
        let texts = all_text(&rt);
        assert!(texts.contains("Current track waveform"), "texts: {texts}");
        assert!(texts.contains("Next track waveform"), "texts: {texts}");
        assert!(!has_key(&rt, "waveform-current-waveform"));
        assert!(!has_key(&rt, "waveform-next-waveform"));
        assert!(!has_key(&rt, "deck-left-waveform"));
        assert!(!has_key(&rt, "deck-right-waveform"));
    }

    #[test]
    fn deck_waveform_stays_pending_until_the_summary_is_cached() {
        let mut state = scene_state("playing");
        state.waveforms.clear();
        let rt = render(state);
        for key in [
            "waveform-outgoing-pending",
            "waveform-incoming-pending",
            "deck-left-pending",
            "deck-right-pending",
        ] {
            assert!(has_key(&rt, key), "missing pending waveform {key}");
        }
        assert!(!has_key(&rt, "waveform-crossover-waveform"));
        assert!(!has_key(&rt, "deck-left-waveform"));
        assert!(!has_key(&rt, "deck-right-waveform"));
        let pending = all_text(&rt)
            .lines()
            .filter(|line| *line == "Waveform pending")
            .count();
        assert_eq!(pending, 4, "expected four pending waveforms without cache");
    }

    #[test]
    fn master_gain_and_vu_show_live_state() {
        let rt = render(scene_state("playing"));
        let texts = all_text(&rt);
        assert!(
            !texts.contains("Placeholder"),
            "master placeholder should be gone: {texts}"
        );
        let elements = rt.elements();
        let gain = elements
            .iter()
            .find(|element| element.key.as_deref() == Some("master-gain-value"))
            .and_then(|element| element.text.as_deref());
        assert_eq!(gain, Some("80%"), "master gain should show its snapshot value");
        let master = elements
            .iter()
            .find(|element| element.key.as_deref() == Some("master-controls"))
            .expect("master controls");
        assert!(!master.disabled, "master controls should be enabled");
        let slider = elements
            .iter()
            .find(|element| element.key.as_deref() == Some("master-gain-slider"))
            .expect("master gain slider");
        assert!(!slider.disabled, "master gain slider should be enabled");
        assert_eq!(slider.label.as_deref(), Some("Master gain"));
        let (thumb, _) = rt
            .presented("master-gain-thumb")
            .expect("master gain slider should show a thumb");
        assert!(thumb[2] > 0.0 && thumb[3] > 0.0, "slider thumb hidden: {thumb:?}");
        let vu = elements
            .iter()
            .find(|element| element.key.as_deref() == Some("master-vu"))
            .expect("master VU");
        assert!(!vu.disabled, "master VU should be enabled");
        assert_eq!(vu.label.as_deref(), Some("Master stereo level"));
        for channel in ["left", "right"] {
            assert!(has_key(&rt, &format!("master-vu-{channel}-bar")));
            assert!(has_key(&rt, &format!("master-vu-{channel}-fill")));
        }
        let left_bar = element_by_key(&rt, "master-vu-left-bar").rect;
        let right_bar = element_by_key(&rt, "master-vu-right-bar").rect;
        assert_eq!(left_bar[0], right_bar[0], "L/R bars share the same left edge");
        assert_eq!(left_bar[2], right_bar[2], "L/R bars share the same width");
        let left_fill = element_by_key(&rt, "master-vu-left-fill").rect;
        let right_fill = element_by_key(&rt, "master-vu-right-fill").rect;
        assert!((left_fill[2] / left_bar[2] - 0.62).abs() < 0.02);
        assert!((right_fill[2] / right_bar[2] - 0.48).abs() < 0.02);
        let top = element_by_key(&rt, "top-bar").rect;
        let meter_right = left_bar[0] + left_bar[2];
        assert!(
            (top[0] + top[2] - meter_right - 14.0).abs() < 1.5,
            "meter should line up with the top bar's right padding: {meter_right} vs {top:?}"
        );
    }

    #[test]
    fn vu_meter_eases_level_changes() {
        let mut rt = render(scene_state("playing"));
        let before = element_by_key(&rt, "master-vu-left-fill").rect[2];
        let bar_width = element_by_key(&rt, "master-vu-left-bar").rect[2];
        rt.update(|state, tx| {
            state.live.as_mut().expect("live event").master_left = 0.05;
            tx.animated();
        });
        rt.frame(1.0 / 60.0);
        let mid = element_by_key(&rt, "master-vu-left-fill").rect[2];
        let target = bar_width * 0.05;
        assert!(mid < before, "meter should start dropping: {before} -> {mid}");
        assert!(
            mid > target + 0.5,
            "meter should not snap straight to the new level: {mid} vs {target}"
        );
        for _ in 0..60 {
            rt.frame(1.0 / 60.0);
        }
        let after = element_by_key(&rt, "master-vu-left-fill").rect[2];
        assert!((after - target).abs() < 0.5, "meter should settle: {after} vs {target}");
    }

    #[test]
    fn live_events_update_remaining_time_runout_and_levels() {
        let mut state = scene_state("playing");
        state.live = None;
        let mut rt = render(state);
        let texts = all_text(&rt);
        assert!(texts.contains("3:00 · 1 track"), "texts: {texts}");
        assert!(!texts.contains("Ends in"), "texts: {texts}");
        assert!(texts.contains("Set ends in"), "texts: {texts}");
        assert!(texts.contains("—"), "texts: {texts}");
        let current_time = rt
            .elements()
            .into_iter()
            .find(|element| element.key.as_deref() == Some("deck-left-time"))
            .and_then(|element| element.text);
        assert_eq!(current_time.as_deref(), Some("0:40"));

        rt.update(|state, tx| {
            assert!(state.apply_event(BrainEvent::Live(
                crate::fixtures::live_event(),
            )));
            tx.instant();
        });
        rt.frame(1.0 / 60.0);
        let texts = all_text(&rt);
        assert!(texts.contains("3:00 · 1 track"), "texts: {texts}");
        assert!(texts.contains("1:29:48"), "texts: {texts}");
        let current_time = rt
            .elements()
            .into_iter()
            .find(|element| element.key.as_deref() == Some("deck-left-time"))
            .and_then(|element| element.text);
        assert_eq!(current_time.as_deref(), Some("-0:28"));
    }

    #[test]
    fn transport_runout_stays_visible_without_a_planned_length() {
        let mut state = scene_state("playing");
        state.snapshot.planned_length_seconds = None;
        state.live = None;
        let rt = render(state);
        assert!(has_key(&rt, "transport-runout"));
        assert!(all_text(&rt).contains("Set ends in"));
    }

    #[test]
    fn queue_metadata_columns_align_across_rows() {
        let mut state = scene_state("ordered");
        for features in &mut state.snapshot.track_features {
            match features.track_id {
                1_000_000 => {
                    features.key = "10A".to_string();
                    features.energy_rating = Some(10);
                    features.duration = 600.0;
                }
                1_000_001 => {
                    features.key = "8B".to_string();
                    features.energy_rating = Some(7);
                    features.duration = 40.0;
                }
                _ => {}
            }
        }
        let rt = render(state);
        for column in ["key", "energy", "time"] {
            let first = element_by_key(&rt, &format!("queue-meta-{column}-0")).rect;
            let second = element_by_key(&rt, &format!("queue-meta-{column}-1")).rect;
            assert_eq!(first[0], second[0], "{column} column x position");
            assert_eq!(first[2], second[2], "{column} column width");
        }
        assert_eq!(
            element_by_key(&rt, "queue-count").text.as_deref(),
            Some("10:40 · 2 tracks"),
            "queue header should total every queued track's duration"
        );
    }

    #[test]
    fn playing_fixture_shows_snapshot_state_warnings_and_errors() {
        let rt = render(scene_state("playing"));
        assert_shell_regions(&rt);
        let texts = all_text(&rt);
        assert!(!has_key(&rt, "playback-state"));
        assert!(!has_key(&rt, "preload-lock"));
        assert!(!texts.contains("Preload lock active"), "texts: {texts}");
        assert!(texts.contains("Track 1000000 — artist-a"));
        assert!(texts.contains("Track 1000001"));
        assert!(texts.contains("Phrase plan · In progress"));
        assert!(has_key(&rt, "queue-lock-0"), "locked row should show its lock marker");
        assert!(has_key(&rt, "queue-next-0"), "next row should show its Next marker");
        assert!(texts.contains("next track is locked by the Preload lock"));
        assert!(texts.contains("3:00 · 1 track"), "texts: {texts}");
        assert!(texts.contains("path does not exist"));
        assert!(texts.contains("Analysing 1 track"));
        assert!(texts.contains("75%"));
        assert!(texts.contains("1 warning · 1 error"));
        assert!(has_key(&rt, "queue-row-0"));
        assert!(has_key(&rt, "queue-art-0"));
        assert!(
            texts.contains("Title 1000001") && texts.contains("Unknown artist"),
            "queue row should show the track title and artist: {texts}"
        );
        assert!(has_key(&rt, "queue-order-badge"));
        assert!(texts.contains("Ordered"));
        assert!(
            texts.contains("Pin"),
            "pinned Queue row should show its Pin marker: {texts}"
        );
        assert!(has_key(&rt, "log-folder"));
        assert!(texts.contains("logs/session-1"));
    }

    #[test]
    fn diagnostics_count_persists_after_messages_expire() {
        let mut state = scene_state("playing");
        state.fixture = false;
        let snapshot = state.snapshot.clone();
        state.apply_event(BrainEvent::Snapshot(snapshot));
        let mut rt = render(state);
        let texts = all_text(&rt);
        assert!(texts.contains("1 warning · 1 error"), "texts: {texts}");
        assert!(texts.contains("path does not exist"), "texts: {texts}");

        rt.update(|state, tx| {
            state.expire_notices_for_test();
            tx.instant();
        });
        rt.frame(0.0);
        let texts = all_text(&rt);
        assert!(texts.contains("1 warning · 1 error"), "texts: {texts}");
        assert!(!texts.contains("path does not exist"), "texts: {texts}");
    }

    #[test]
    fn fallback_fixture_surfaces_warnings_and_errors() {
        let rt = render(scene_state("fallback"));
        assert_shell_regions(&rt);
        let texts = all_text(&rt);
        assert!(!has_key(&rt, "transition-status"));
        assert!(
            texts.contains("track 1000001 has not been analysed; using Default fade"),
            "fallback warning missing: {texts}"
        );
        assert!(texts.contains("path does not exist"), "snapshot error missing: {texts}");
        assert!(texts.contains("2 warnings · 1 error"), "texts: {texts}");
        let bottom = element_by_key(&rt, "bottom-columns").rect;
        let first = element_by_key(&rt, "diagnostic-0").rect;
        assert!(
            first[1] >= bottom[1] + bottom[3] - 0.5,
            "warning labels should sit below the main panels: {first:?} vs {bottom:?}"
        );
        assert!(
            first[1] + first[3] <= 800.0,
            "warning labels should stay inside the window: {first:?}"
        );
    }

    #[test]
    fn close_confirmation_dialog_offers_cancel_and_close_window() {
        let mut state = scene_state("playing");
        state.close_confirmation = true;
        let mut rt = render(state);
        assert!(has_key(&rt, "close-dialog"));
        let texts = all_text(&rt);
        assert!(texts.contains("Stop music and close?"));
        assert!(texts.contains("Closing the window stops playback and ends the session."));
        assert!(texts.contains("Close window"));
        assert!(texts.contains("Cancel"));
        click_key(&mut rt, "close-cancel", Mods::NONE);
        assert!(!has_key(&rt, "close-dialog"));
        assert!(!rt.state.close_confirmation);
    }

    #[test]
    fn analysing_fixture_shows_import_and_analysis_progress() {
        let rt = render(scene_state("analysing"));
        assert_shell_regions(&rt);
        let texts = all_text(&rt);
        assert!(texts.contains("Importing 0/3 paths"), "texts: {texts}");
        assert!(texts.contains("Analysing 1 track"));
        assert!(texts.contains("75%"));
        assert!(!has_key(&rt, "playback-state"));
    }

    #[test]
    fn analysis_tracker_accumulates_across_tracks_in_a_batch() {
        let make = |statuses: Vec<AnalysisStatus>| LibrarySnapshot {
            tracks: statuses
                .into_iter()
                .enumerate()
                .map(|(index, analysis_status)| LibraryTrack {
                    track_id: 10_000 + index,
                    title: format!("Song {index}"),
                    artist: Some("artist".into()),
                    album: None,
                    duration: 180.0,
                    bpm: 120.0,
                    key: "8A".into(),
                    energy_rating: Some(5),
                    analysis_status,
                })
                .collect(),
            crates: Vec::new(),
        };
        let analysing = |progress: f64| AnalysisStatus::Analysing { progress };
        let mut state = scene_state("analysing");
        state.snapshot.import_progress = None;
        state.snapshot.analysis_progress.clear();

        state.apply_event(BrainEvent::LibrarySnapshot(make(vec![analysing(0.0); 4])));
        let entries = progress_entries(&state.snapshot, &state.library, state.analysis_batch);
        assert_eq!(entries[0].label, "Analysing 4 tracks");
        assert_eq!(entries[0].fraction, 0.0);

        state.apply_event(BrainEvent::LibrarySnapshot(make(vec![
            analysing(0.5),
            analysing(0.0),
            analysing(0.0),
            analysing(0.0),
        ])));
        let entries = progress_entries(&state.snapshot, &state.library, state.analysis_batch);
        assert_eq!(entries[0].fraction, 0.125);

        state.apply_event(BrainEvent::LibrarySnapshot(make(vec![
            AnalysisStatus::Analysed,
            analysing(0.0),
            analysing(0.0),
            analysing(0.0),
        ])));
        let entries = progress_entries(&state.snapshot, &state.library, state.analysis_batch);
        assert_eq!(entries[0].label, "Analysing 3 tracks");
        assert_eq!(entries[0].fraction, 0.25);

        state.apply_event(BrainEvent::LibrarySnapshot(make(vec![
            AnalysisStatus::Analysed,
            analysing(0.5),
            analysing(0.0),
            analysing(0.0),
        ])));
        let entries = progress_entries(&state.snapshot, &state.library, state.analysis_batch);
        assert_eq!(entries[0].fraction, 0.375);

        state.apply_event(BrainEvent::LibrarySnapshot(make(vec![
            AnalysisStatus::Analysed,
            AnalysisStatus::Failed {
                message: "bad file".into(),
            },
            analysing(0.0),
            analysing(0.5),
        ])));
        let entries = progress_entries(&state.snapshot, &state.library, state.analysis_batch);
        assert_eq!(entries[0].label, "Analysing 2 tracks");
        assert_eq!(entries[0].fraction, 0.625);

        state.apply_event(BrainEvent::LibrarySnapshot(make(vec![
            AnalysisStatus::Analysed,
            AnalysisStatus::Failed {
                message: "bad file".into(),
            },
            AnalysisStatus::Analysed,
            AnalysisStatus::Analysed,
        ])));
        assert!(
            progress_entries(&state.snapshot, &state.library, state.analysis_batch).is_empty()
        );

        state.apply_event(BrainEvent::LibrarySnapshot(make(vec![
            analysing(0.25),
            analysing(0.0),
        ])));
        let entries = progress_entries(&state.snapshot, &state.library, state.analysis_batch);
        assert_eq!(entries[0].label, "Analysing 2 tracks");
        assert_eq!(entries[0].fraction, 0.125);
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
        assert!(has_key(&rt, "queue-row-0"));
        assert!(!has_key(&rt, "playback-state"));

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
        assert!(texts.contains("Resume"), "paused transport should offer Resume: {texts}");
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
            "3:40 · 5 tracks",
            "Re-analyse",
        ] {
            assert!(texts.contains(expected), "missing {expected:?}: {texts}");
        }
        assert!(has_key(&rt, "reanalyse-track-1000000"));
        assert!(has_key(&rt, "reanalyse-track-1000002"));
        assert!(has_key(&rt, "reanalyse-track-1000004"));
        assert!(!has_key(&rt, "reanalyse-track-1000003"));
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
        assert!(!has_key(&rt, "library-search-clear"));
        rt.update(|state, tx| {
            state.set_search("artist-b");
            tx.instant();
        });
        rt.frame(1.0 / 60.0);
        assert!(!has_key(&rt, "track-row-1000000"));
        assert!(has_key(&rt, "track-row-1000002"));
        assert!(has_key(&rt, "library-search-clear"));
        let search_box = element_by_key(&rt, "library-search").rect;
        let clear = element_by_key(&rt, "library-search-clear").rect;
        assert!(
            clear[0] >= search_box[0]
                && clear[1] >= search_box[1]
                && clear[0] + clear[2] <= search_box[0] + search_box[2]
                && clear[1] + clear[3] <= search_box[1] + search_box[3],
            "clear button should sit inside the search box: {clear:?} vs {search_box:?}"
        );
        click_key(&mut rt, "library-search-clear", Mods::NONE);
        assert!(rt.state.search.text.is_empty());
        assert!(!has_key(&rt, "library-search-clear"));
        assert!(has_key(&rt, "track-row-1000000"));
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
        click_key(&mut rt, "library-search-clear", Mods::NONE);
        assert!(rt.state.search.text.is_empty());
        assert!(has_key(&rt, "track-row-1000000"));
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

    #[test]
    fn crates_render_in_the_rail_and_switch_the_song_list_including_empty_views() {
        let mut rt = render(scene_state("playing"));
        assert!(has_key(&rt, "crate-row-7"));
        assert!(has_key(&rt, "crate-row-8"));
        assert!(has_key(&rt, "crate-rename-7"));
        assert!(has_key(&rt, "crate-delete-7"));
        let texts = all_text(&rt);
        assert!(texts.contains("Warm-up"), "texts: {texts}");
        assert!(texts.contains("Peak"), "texts: {texts}");
        for id in 1_000_000..=1_000_004 {
            assert!(has_key(&rt, &format!("track-row-{id}")));
        }

        click_key(&mut rt, "crate-row-8", Mods::NONE);
        assert_eq!(rt.state.library_view, LibraryView::Crate(8));
        let texts = all_text(&rt);
        assert!(texts.contains("This crate is empty"), "texts: {texts}");
        assert!(texts.contains("0:00 · 0 tracks"), "texts: {texts}");
        for id in 1_000_000..=1_000_004 {
            assert!(!has_key(&rt, &format!("track-row-{id}")));
        }

        click_key(&mut rt, "crate-row-7", Mods::NONE);
        assert_eq!(rt.state.library_view, LibraryView::Crate(7));
        let texts = all_text(&rt);
        assert!(texts.contains("Warm-up"), "texts: {texts}");
        assert!(texts.contains("3:40 · 2 tracks"), "texts: {texts}");
        assert!(has_key(&rt, "track-row-1000000"));
        assert!(has_key(&rt, "track-row-1000001"));
        assert!(!has_key(&rt, "track-row-1000002"));
        assert!(has_key(&rt, "crate-remove-track-1000000"));
        assert!(!has_key(&rt, "crate-remove-track-1000002"));

        click_key(&mut rt, "rail-all-tracks", Mods::NONE);
        assert_eq!(rt.state.library_view, LibraryView::All);
        assert!(has_key(&rt, "track-row-1000004"));
    }

    #[test]
    fn row_highlight_selection_supports_single_toggle_and_shift_range() {
        let mut rt = render(scene_state("playing"));
        click_key(&mut rt, "track-row-1000000", Mods::NONE);
        assert_eq!(rt.state.selected_tracks, vec![1_000_000]);
        assert!(has_key(&rt, "selection-bar"));
        let texts = all_text(&rt);
        assert!(texts.contains("1 selected"), "texts: {texts}");

        click_key(&mut rt, "track-row-1000002", Mods::CMD);
        assert_eq!(rt.state.selected_tracks, vec![1_000_000, 1_000_002]);
        click_key(&mut rt, "track-row-1000003", Mods::CTRL);
        assert_eq!(
            rt.state.selected_tracks,
            vec![1_000_000, 1_000_002, 1_000_003]
        );
        click_key(&mut rt, "track-row-1000002", Mods::CMD);
        assert_eq!(rt.state.selected_tracks, vec![1_000_000, 1_000_003]);

        click_key(&mut rt, "track-row-1000001", Mods::NONE);
        assert_eq!(rt.state.selected_tracks, vec![1_000_001]);
        click_key(&mut rt, "track-row-1000004", Mods::SHIFT);
        assert_eq!(
            rt.state.selected_tracks,
            vec![1_000_001, 1_000_002, 1_000_003, 1_000_004]
        );
        click_key(&mut rt, "track-row-1000002", Mods::SHIFT);
        assert_eq!(rt.state.selected_tracks, vec![1_000_001, 1_000_002]);
    }

    #[test]
    fn crate_dialogs_create_rename_and_confirm_delete() {
        let mut rt = render(scene_state("playing"));
        click_key(&mut rt, "new-crate", Mods::NONE);
        assert!(has_key(&rt, "crate-dialog"));
        assert_eq!(
            rt.state.crate_dialog,
            Some(CrateDialog::Create { track_ids: vec![] })
        );
        let texts = all_text(&rt);
        assert!(texts.contains("New crate"), "texts: {texts}");
        assert!(texts.contains("Create an empty crate."), "texts: {texts}");

        click_key(&mut rt, "crate-name-input", Mods::NONE);
        for ch in "Night".chars() {
            rt.key(KeyEvent {
                key: Key::Text(ch.to_string()),
                mods: Mods::NONE,
            });
        }
        rt.frame(1.0 / 60.0);
        assert_eq!(rt.state.dialog_name.text, "Night");
        click_key(&mut rt, "crate-dialog-confirm", Mods::NONE);
        assert!(rt.state.crate_dialog.is_none());
        assert!(!has_key(&rt, "crate-dialog"));

        click_key(&mut rt, "crate-rename-7", Mods::NONE);
        assert_eq!(
            rt.state.crate_dialog,
            Some(CrateDialog::Rename { crate_id: 7 })
        );
        assert_eq!(rt.state.dialog_name.text, "Warm-up");
        assert_eq!(rt.state.library_view, LibraryView::All);
        click_key(&mut rt, "crate-dialog-cancel", Mods::NONE);
        assert!(rt.state.crate_dialog.is_none());

        click_key(&mut rt, "crate-delete-7", Mods::NONE);
        assert_eq!(
            rt.state.crate_dialog,
            Some(CrateDialog::Delete { crate_id: 7 })
        );
        let texts = all_text(&rt);
        assert!(texts.contains("Delete crate"), "texts: {texts}");
        assert!(
            texts.contains("Delete “Warm-up”? Tracks stay in the Library."),
            "texts: {texts}"
        );
        click_key(&mut rt, "crate-dialog-confirm", Mods::NONE);
        assert!(rt.state.crate_dialog.is_none());
    }

    #[test]
    fn crate_view_selection_shows_crate_actions_and_menu() {
        let mut rt = render(scene_state("playing"));
        click_key(&mut rt, "crate-row-7", Mods::NONE);
        click_key(&mut rt, "track-row-1000000", Mods::NONE);
        assert!(has_key(&rt, "remove-selected-from-crate"));
        assert!(has_key(&rt, "crate-remove-track-1000000"));
        click_key(&mut rt, "add-to-crate-menu", Mods::NONE);
        assert!(rt.state.crate_menu_open);
        assert!(has_key(&rt, "crate-menu"));
        assert!(has_key(&rt, "crate-menu-item-7"));
        assert!(has_key(&rt, "crate-menu-item-8"));
        click_key(&mut rt, "crate-menu-item-8", Mods::NONE);
        assert!(!rt.state.crate_menu_open);
    }

    #[test]
    fn queue_rows_drag_reorder_with_a_drop_hint() {
        let mut state = scene_state("playing");
        state.snapshot.playback_state = TransportState::Stopped;
        state.snapshot.current_track_id = None;
        state.snapshot.next_track_id = None;
        state.snapshot.transition = None;
        state.snapshot.preload_lock = PreloadLock {
            active: false,
            track_id: None,
        };
        state.snapshot.queue = vec![1_000_001, 1_000_003, 1_000_004];
        state.snapshot.pins = vec![0];
        let mut rt = render(state);
        let (source, _) = rt.presented("queue-row-2").expect("source row");
        let (target, _) = rt.presented("queue-row-0").expect("target row");
        assert_eq!(source[3], QUEUE_ROW_HEIGHT);
        let from = (source[0] + source[2] * 0.5, source[1] + source[3] * 0.5);
        let to = (target[0] + target[2] * 0.5, target[1] + target[3] * 0.2);

        rt.pointer_move(from.0, from.1);
        rt.pointer_down(from.0, from.1);
        rt.pointer_move(from.0 + 12.0, from.1 + 2.0);
        rt.frame(1.0 / 60.0);
        assert!(rt.is_app_dragging(), "Queue row drag should start");
        assert_eq!(
            rt.active_app_drag()
                .and_then(|drag| drag.preview_label().map(str::to_owned))
                .as_deref(),
            Some("Title 1000004 — Unknown artist")
        );
        rt.pointer_move(to.0, to.1);
        rt.frame(2.0 / 60.0);
        assert_eq!(rt.state.queue_drop_hint, Some((1_000_001, false)));
        assert_eq!(rt.app_drag_hovered().as_deref(), Some("queue-row-0"));
        rt.pointer_up(to.0, to.1);
        rt.frame(3.0 / 60.0);

        assert!(rt.state.queue_drop_hint.is_none());
        assert_eq!(
            rt.state.snapshot.queue,
            vec![1_000_001, 1_000_003, 1_000_004],
            "the UI sends a move intent instead of reordering locally"
        );
    }

    #[test]
    fn crate_menu_dismisses_on_escape_and_outside_click() {
        let mut rt = render(scene_state("playing"));
        click_key(&mut rt, "track-row-1000000", Mods::NONE);
        click_key(&mut rt, "add-to-crate-menu", Mods::NONE);
        assert!(rt.state.crate_menu_open);
        click_key(&mut rt, "song-list-header", Mods::NONE);
        assert!(!rt.state.crate_menu_open);

        click_key(&mut rt, "add-to-crate-menu", Mods::NONE);
        assert!(rt.state.crate_menu_open);
        rt.key(KeyEvent {
            key: Key::Escape,
            mods: Mods::NONE,
        });
        rt.frame(1.0 / 60.0);
        assert!(!rt.state.crate_menu_open);
    }

    #[test]
    fn ordering_dialog_scene_shows_title_message_progress_and_cancel() {
        let mut rt = render(scene_state("ordering"));
        assert!(has_key(&rt, "ordering-dialog"));
        assert!(has_key(&rt, "ordering-dialog-title"));
        assert!(has_key(&rt, "ordering-dialog-body"));
        assert!(has_key(&rt, "ordering-progress"));
        let progress = rt
            .elements()
            .into_iter()
            .find(|element| element.key.as_deref() == Some("ordering-progress"))
            .expect("ordering progress bar");
        assert_eq!(progress.role, "progressbar");
        let texts = all_text(&rt);
        assert!(texts.contains("Ordering the queue…"), "texts: {texts}");
        assert!(
            texts.contains("Energy aware ordering needs to finish before playback can start."),
            "texts: {texts}"
        );
        click_key(&mut rt, "ordering-cancel", Mods::NONE);
        assert!(!has_key(&rt, "ordering-dialog"));
    }

    #[test]
    fn start_is_disabled_for_empty_and_short_queues() {
        let empty = render(scene_state("idle"));
        let start = empty
            .elements()
            .into_iter()
            .find(|element| element.key.as_deref() == Some("transport-start-stop"))
            .expect("start button");
        assert!(start.disabled, "Start is gated with an empty All tracks view");
        assert!(!has_key(&empty, "ordering-dialog"));
        assert!(!has_key(&empty, "start-gate-warning"));
        let texts = all_text(&empty);
        assert!(
            !texts.contains(
                "Queue is empty; open a Crate or add tracks to the Queue to start Automix"
            ),
            "texts: {texts}"
        );
        assert!(texts.contains("0 warnings · 0 errors"), "texts: {texts}");

        for queue in [vec![1_000_001], vec![1_000_002, 1_000_003]] {
            let mut state = scene_state("unordered");
            state.snapshot.queue = queue;
            state.snapshot.warnings.clear();
            state.snapshot.errors.clear();
            state.snapshot.log_directory = None;
            let rt = render(state);
            let start = rt
                .elements()
                .into_iter()
                .find(|element| element.key.as_deref() == Some("transport-start-stop"))
                .expect("start button");
            assert!(start.disabled, "Start is gated below two analysed queued tracks");
            assert!(!has_key(&rt, "ordering-dialog"));
            assert!(!has_key(&rt, "start-gate-warning"));
            assert!(has_key(&rt, "queue-needs-more"));
            let texts = all_text(&rt);
            assert!(
                texts.contains("Add at least two analysed tracks to the Queue to start Automix"),
                "texts: {texts}"
            );
            assert!(texts.contains("0 warnings · 0 errors"), "texts: {texts}");
        }

        let mut warned = scene_state("unordered");
        warned.snapshot.queue = vec![1_000_001];
        warned.snapshot.warnings = vec![Diagnostic {
            code: "not_enough_tracks".into(),
            message: "Start needs at least two analysed queued tracks; 1 analysed".into(),
            track_id: None,
            path: None,
        }];
        let rt = render(warned);
        let texts = all_text(&rt);
        assert!(
            texts.contains("Start needs at least two analysed queued tracks; 1 analysed"),
            "Start shows the Brain's warning when gated: {texts}"
        );
    }

    #[test]
    fn seeded_fixture_shows_unordered_queue_and_skipped_warning() {
        let rt = render(scene_state("seeded"));
        assert_shell_regions(&rt);
        let texts = all_text(&rt);
        assert!(texts.contains("Unordered"), "texts: {texts}");
        assert!(
            texts.contains("Skipped 1 unanalysed tracks from crate Warm-up"),
            "texts: {texts}"
        );
        assert!(has_key(&rt, "queue-row-0"));
        assert!(has_key(&rt, "queue-row-1"));
    }

    #[test]
    fn start_with_empty_queue_in_crate_view_waits_for_the_brain_link() {
        let mut state = scene_state("idle");
        state.library_view = LibraryView::Crate(7);
        let mut rt = render(state);
        click_key(&mut rt, "transport-start-stop", Mods::NONE);
        assert!(!has_key(&rt, "ordering-dialog"));
        assert!(rt.state.snapshot.queue.is_empty());
        let texts = all_text(&rt);
        assert!(
            !texts.contains("open a Crate or add tracks to the Queue to start Automix"),
            "texts: {texts}"
        );
        assert!(texts.contains("0 warnings · 0 errors"), "texts: {texts}");
    }

    #[test]
    fn transport_controls_reflect_playing_paused_and_stopped_state() {
        let playing = render(scene_state("playing"));
        let playing_text = all_text(&playing);
        assert!(playing_text.contains("Pause"), "texts: {playing_text}");
        assert!(
            playing_text.contains("Stop Automix"),
            "texts: {playing_text}"
        );
        assert!(playing_text.contains("Next"), "texts: {playing_text}");
        let enabled = |rt: &rune::Runtime<State>, key: &str| {
            !rt.elements()
                .into_iter()
                .find(|element| element.key.as_deref() == Some(key))
                .unwrap_or_else(|| panic!("missing {key}"))
                .disabled
        };
        assert!(enabled(&playing, "transport-pause"));
        assert!(enabled(&playing, "transport-start-stop"));
        assert!(enabled(&playing, "transport-next"));

        let mut paused_state = scene_state("playing");
        paused_state.snapshot.playback_state = TransportState::Paused;
        paused_state.snapshot.transition = None;
        let paused = render(paused_state);
        let paused_text = all_text(&paused);
        assert!(paused_text.contains("Resume"), "texts: {paused_text}");
        assert!(
            paused_text.contains("Stop Automix"),
            "texts: {paused_text}"
        );
        assert!(enabled(&paused, "transport-pause"));
        assert!(enabled(&paused, "transport-start-stop"));
        assert!(!enabled(&paused, "transport-next"));

        let stopped = render(scene_state("ordered"));
        let stopped_text = all_text(&stopped);
        assert!(
            stopped_text.contains("Start Automix"),
            "texts: {stopped_text}"
        );
        assert!(!enabled(&stopped, "transport-pause"));
        assert!(enabled(&stopped, "transport-start-stop"));
        assert!(!enabled(&stopped, "transport-next"));

        let playing_button = element_by_key(&playing, "transport-start-stop").rect;
        let stopped_button = element_by_key(&stopped, "transport-start-stop").rect;
        assert!(
            (playing_button[2] - stopped_button[2]).abs() < 0.5
                && (playing_button[3] - stopped_button[3]).abs() < 0.5,
            "start/stop button should keep the same size in both states: {playing_button:?} vs {stopped_button:?}"
        );

        let row = element_by_key(&stopped, "transport-row").rect;
        let top_pad = stopped_button[1] - row[1];
        let bottom_pad = row[1] + row[3] - (stopped_button[1] + stopped_button[3]);
        assert!(
            (top_pad - bottom_pad).abs() < 0.5,
            "automix button padding should be symmetric: {top_pad} above vs {bottom_pad} below"
        );
        let deck_bottom = element_by_key(&stopped, "deck-left").rect;
        let panel_top = element_by_key(&stopped, "library-rail").rect;
        let gap_above = stopped_button[1] - (deck_bottom[1] + deck_bottom[3]);
        let gap_below = panel_top[1] - (stopped_button[1] + stopped_button[3]);
        assert!(
            (gap_above - gap_below).abs() < 0.5,
            "automix button should sit midway between decks and panels: {gap_above} above vs {gap_below} below"
        );
        let center_y = |key: &str| {
            let rect = element_by_key(&stopped, key).rect;
            rect[1] + rect[3] / 2.0
        };
        let controls_y = center_y("transport-controls");
        for key in ["transport-planned", "transport-right"] {
            assert!(
                (center_y(key) - controls_y).abs() < 0.5,
                "{key} should be vertically centered with the transport buttons"
            );
        }
    }

    #[test]
    fn stop_confirmation_asks_before_stopping_and_cancel_keeps_playing() {
        let mut rt = render(scene_state("playing"));
        click_key(&mut rt, "transport-start-stop", Mods::NONE);
        assert!(has_key(&rt, "stop-dialog"));
        assert!(rt.state.stop_confirmation);
        let texts = all_text(&rt);
        assert!(
            texts.contains("End the session? Music fades out."),
            "texts: {texts}"
        );
        click_key(&mut rt, "stop-cancel", Mods::NONE);
        assert!(!has_key(&rt, "stop-dialog"));
        assert!(!rt.state.stop_confirmation);
        assert_eq!(rt.state.snapshot.playback_state, TransportState::Playing);

        click_key(&mut rt, "transport-start-stop", Mods::NONE);
        assert!(has_key(&rt, "stop-dialog"));
        click_key(&mut rt, "stop-confirm", Mods::NONE);
        assert!(!has_key(&rt, "stop-dialog"));
        assert!(!rt.state.stop_confirmation);
        assert_eq!(rt.state.snapshot.playback_state, TransportState::Playing);
    }

    #[test]
    fn planned_length_control_offers_every_option_and_custom_dialog_validates_minutes() {
        let mut rt = render(scene_state("playing"));
        assert!(
            all_text(&rt).contains("1.5 h"),
            "active snapshot planned length should show 1.5 h"
        );
        click_key(&mut rt, "planned-length", Mods::NONE);
        assert!(has_key(&rt, "planned-length-menu"));
        let texts = all_text(&rt);
        for label in ["Off", "30 min", "1 h", "1.5 h", "2 h", "Custom…"] {
            assert!(
                texts.contains(label),
                "missing planned option {label}: {texts}"
            );
        }
        for key in [
            "planned-length-off",
            "planned-length-30m",
            "planned-length-1h",
            "planned-length-90m",
            "planned-length-2h",
            "planned-length-custom",
        ] {
            assert!(has_key(&rt, key), "missing planned option {key}");
        }

        click_key(&mut rt, "planned-length-custom", Mods::NONE);
        assert!(!has_key(&rt, "planned-length-menu"));
        assert!(has_key(&rt, "planned-length-dialog"));
        let confirm_disabled = |rt: &rune::Runtime<State>| {
            rt.elements()
                .into_iter()
                .find(|element| element.key.as_deref() == Some("planned-length-confirm"))
                .unwrap_or_else(|| panic!("missing planned-length-confirm"))
                .disabled
        };
        assert!(
            confirm_disabled(&rt),
            "empty custom length should disable Set"
        );
        click_key(&mut rt, "planned-length-input", Mods::NONE);
        for ch in "45".chars() {
            rt.key(KeyEvent {
                key: Key::Text(ch.to_string()),
                mods: Mods::NONE,
            });
        }
        rt.frame(1.0 / 60.0);
        assert_eq!(rt.state.planned_length_input.text, "45");
        assert!(!confirm_disabled(&rt));
        click_key(&mut rt, "planned-length-confirm", Mods::NONE);
        assert!(!has_key(&rt, "planned-length-dialog"));
        assert!(!rt.state.planned_length_dialog_open);
        assert!(rt.state.planned_length_input.text.is_empty());
    }

    #[test]
    fn planned_length_label_reflects_snapshot_values() {
        for (seconds, expected) in [
            (None, "Off"),
            (Some(1800.0), "30 min"),
            (Some(3600.0), "1 h"),
            (Some(5400.0), "1.5 h"),
            (Some(7200.0), "2 h"),
            (Some(2700.0), "45 min"),
            (Some(12.0), "12 s"),
            (Some(75.0), "1.25 min"),
            (Some(90.0), "1.5 min"),
        ] {
            let mut state = scene_state("playing");
            state.snapshot.planned_length_seconds = seconds;
            let rt = render(state);
            let planned = rt
                .elements()
                .into_iter()
                .find(|element| element.key.as_deref() == Some("planned-length"))
                .expect("planned set length control");
            let label = planned.label.unwrap_or_default();
            assert_eq!(label, "Planned set length");
            assert!(
                all_text(&rt).contains(expected),
                "expected planned label {expected:?}"
            );
        }
    }
    #[test]
    fn playing_fixture_renders_cover_art_and_full_deck_metadata() {
        let rt = render(scene_state("playing"));
        assert!(has_key(&rt, "deck-left-art-image"));
        assert!(has_key(&rt, "deck-right-art-placeholder"));
        let elements = rt.elements();
        let text_for = |key: &str| {
            elements
                .iter()
                .find(|element| element.key.as_deref() == Some(key))
                .and_then(|element| element.text.clone())
                .unwrap_or_else(|| panic!("{key} missing"))
        };
        assert_eq!(text_for("deck-left-title"), "Track 1000000 — artist-a");
        assert_eq!(text_for("deck-left-bpm"), "120");
        assert_eq!(text_for("deck-left-key"), "8B");
        assert_eq!(text_for("deck-left-time"), "-0:28");
        assert_eq!(text_for("deck-right-title"), "Track 1000001");
        assert_eq!(text_for("deck-right-bpm"), "126");
        assert_eq!(text_for("deck-right-key"), "9A");
        assert_eq!(text_for("deck-right-time"), "-3:00");
    }

    #[test]
    fn settings_dialog_shows_queue_end_log_status_versions_and_closes() {
        let mut rt = render(scene_state("playing"));
        assert!(!has_key(&rt, "settings-dialog"));
        click_key(&mut rt, "settings-button", Mods::NONE);
        assert!(has_key(&rt, "settings-dialog"));
        assert!(has_key(&rt, "settings-dialog-title"));
        for key in [
            "queue-end-repeat",
            "queue-end-stop",
            "settings-log-folder",
            "settings-audio-status",
            "settings-engine-status",
            "settings-versions",
            "settings-done",
        ] {
            assert!(has_key(&rt, key), "missing settings element {key}");
        }
        let texts = all_text(&rt);
        assert!(texts.contains("Queue end behaviour"), "texts: {texts}");
        assert!(
            texts.contains("Start a fresh Pass over the tracks already played in this Session."),
            "texts: {texts}"
        );
        assert!(
            texts.contains("End the Session when the Queue drains."),
            "texts: {texts}"
        );
        assert!(texts.contains("logs/session-1"), "texts: {texts}");
        assert!(texts.contains("Default output · playing"), "texts: {texts}");
        assert!(
            texts.contains("Connected · Library open · 5 tracks · 2 crates"),
            "texts: {texts}"
        );
        assert!(texts.contains("UI 0.1.0"), "texts: {texts}");
        assert!(texts.contains("Brain 0.1.0"), "texts: {texts}");
        assert!(texts.contains("Engine 0.1.0"), "texts: {texts}");
        assert!(texts.contains("Protocol 1"), "texts: {texts}");
        let repeat = element_by_key(&rt, "queue-end-repeat");
        assert_eq!(repeat.label.as_deref(), Some("Queue end behaviour: Repeat"));
        click_key(&mut rt, "queue-end-stop", Mods::NONE);
        assert!(has_key(&rt, "settings-dialog"));
        click_key(&mut rt, "settings-done", Mods::NONE);
        assert!(!has_key(&rt, "settings-dialog"));

        let mut stopped = scene_state("settings");
        stopped.snapshot.queue_end_behavior = QueueEndBehavior::Stop;
        stopped.snapshot.errors.push(Diagnostic {
            code: "audio_error".into(),
            message: "output device lost".into(),
            track_id: None,
            path: None,
        });
        let rt = render(stopped);
        let texts = all_text(&rt);
        assert!(
            texts.contains("Audio error · output device lost"),
            "texts: {texts}"
        );
        let stop = element_by_key(&rt, "queue-end-stop");
        assert_eq!(stop.label.as_deref(), Some("Queue end behaviour: Stop"));
    }

    #[test]
    fn library_rail_log_folder_is_an_openable_link() {
        let rt = render(scene_state("playing"));
        let log_link = element_by_key(&rt, "log-folder");
        assert_eq!(log_link.role, "button");
        assert_eq!(log_link.label.as_deref(), Some("Open session log folder"));
        assert!(all_text(&rt).contains("1 warning · 1 error"));
    }

    #[test]
    fn empty_state_messages_are_vertically_centered() {
        let rt = render(scene_state("idle"));
        let center_y = |rect: [f32; 4]| rect[1] + rect[3] / 2.0;
        for (strip_key, message) in [
            ("waveform-current", "Current track waveform"),
            ("waveform-next", "Next track waveform"),
            (
                "deck-left-empty-wave",
                "Playback visuals appear when the Session starts",
            ),
            (
                "deck-right-empty-wave",
                "Queue tracks or open a Crate to start",
            ),
        ] {
            let text = rt
                .elements()
                .into_iter()
                .find(|element| element.text.as_deref() == Some(message))
                .unwrap_or_else(|| panic!("missing message {message}"));
            let container = element_by_key(&rt, strip_key).rect;
            let center = center_y(text.rect);
            let expected = center_y(container);
            assert!(
                (center - expected).abs() < 0.5,
                "{strip_key}: {message:?} centered at {center} vs {expected}"
            );
        }
    }

    #[test]
    fn deck_cards_without_cover_art_keep_placeholders() {
        let rt = render(scene_state("idle"));
        assert!(has_key(&rt, "deck-left-art-placeholder"));
        assert!(has_key(&rt, "deck-right-art-placeholder"));
        assert!(!has_key(&rt, "deck-left-art-image"));
        assert!(!has_key(&rt, "deck-right-art-image"));
    }
}
