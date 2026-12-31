//! The throwaway Phase 4 capability-spike window.

use rune::{
    Color, Cursor, Cx, Drag, DragPayload, El, PayloadHover, PayloadHoverPhase, Phase, PointerEvent,
    Spring, TextStyle, Tx, canvas_live, canvas_with, col, el, memo, row, text,
};

use crate::model::{
    BAR_SECONDS, COLOR_ACCENT, COLOR_ACCENT_SOFT, COLOR_BG, COLOR_BORDER, COLOR_DIM,
    COLOR_MUTED, COLOR_PANEL, COLOR_ROW_ALT, COLOR_STRIP, COLOR_TEXT, COLOR_WARN, DragKind,
    INCOMING_DURATION, LANE_HEIGHT, OUTGOING_DURATION, State, ViewMode, track_label,
};
use crate::waveform::{Mapping, waveform_shape};

const ROW_HEIGHT: f32 = 30.0;

fn body() -> TextStyle {
    TextStyle::new(12.0, 400.0)
}

fn small() -> TextStyle {
    TextStyle::new(10.5, 400.0)
}

fn tiny() -> TextStyle {
    TextStyle::new(9.5, 500.0)
}

fn heading() -> TextStyle {
    TextStyle::new(9.5, 700.0).tracking(0.85)
}

fn title() -> TextStyle {
    TextStyle::new(14.0, 700.0)
}

fn numeric() -> TextStyle {
    TextStyle::new(10.5, 500.0).features("'tnum' 1")
}

pub fn view(state: &State, cx: &mut Cx<State>) -> El {
    col()
        .key("spike-root")
        .w_full()
        .h_full()
        .fill(COLOR_BG)
        .motion(Spring::NONE)
        .padding(12.0)
        .gap(8.0)
        .child(header(state))
        .child(waveform_section(state, cx))
        .child(lists_section(state))
        .child(footer(state))
}

fn header(state: &State) -> El {
    let mode_label = match state.view_mode {
        ViewMode::Strips => "View: Overview strips",
        ViewMode::Crossover => "View: Crossover preview",
    };
    let mut controls = row().gap(6.0).items_center();
    controls = controls.child(button("toggle-view", mode_label, |s: &mut State| {
        s.view_mode = match s.view_mode {
            ViewMode::Strips => ViewMode::Crossover,
            ViewMode::Crossover => ViewMode::Strips,
        };
        s.last_event = "view toggled".to_string();
    }));
    controls = controls.child(button(
        "toggle-animate",
        if state.animate {
            "Animation: on"
        } else {
            "Animation: off"
        },
        |s: &mut State| {
            s.animate = !s.animate;
            s.last_event = format!("animation {}", if s.animate { "on" } else { "off" });
        },
    ));
    if state.custom() {
        controls = controls.child(button("reset-transition", "Reset", |s: &mut State| {
            s.reset_edit();
        }));
    }
    row()
        .key("header")
        .w_full()
        .gap(10.0)
        .items_center()
        .child(
            text("Phase 4 Rune capability spike")
                .font(title())
                .color(COLOR_TEXT),
        )
        .child(
            text("throwaway")
                .font(tiny())
                .color(COLOR_DIM),
        )
        .child(el().grow(1.0))
        .child(controls)
}

fn button(
    key: &'static str,
    label: impl Into<String>,
    on_press: impl Fn(&mut State) + 'static,
) -> El {
    row()
        .key(key)
        .role("button")
        .focusable(true)
        .h(24.0)
        .px(8.0)
        .center()
        .radius(4.0)
        .fill(COLOR_PANEL)
        .border(1.0, COLOR_BORDER)
        .cursor(Cursor::Pointer)
        .on_press(on_press)
        .child(text(label.into()).font(tiny()).color(COLOR_TEXT))
}

fn waveform_section(state: &State, cx: &mut Cx<State>) -> El {
    let mut section = col().key("waveform-section").w_full().gap(4.0);
    match state.view_mode {
        ViewMode::Strips => {
            section = section
                .child(section_caption("Full-width overview strips"))
                .child(overview_lane(state, false))
                .child(overview_lane(state, true));
        }
        ViewMode::Crossover => {
            let width = cx
                .layout_size("crossover-lanes")
                .map_or(1160.0, |size| size[0]);
            section = section
                .child(crossover_caption(state))
                .child(crossover_preview(state, width));
        }
    }
    section
}

fn section_caption(label: &str) -> El {
    text(label.to_uppercase())
        .font(heading())
        .color(COLOR_DIM)
}

fn overview_lane(state: &State, incoming: bool) -> El {
    let (key, duration, summary, phrases) = if incoming {
        (
            "wave-next",
            INCOMING_DURATION,
            state.summary_in.clone(),
            state.phrases_in.clone(),
        )
    } else {
        (
            "wave-current",
            OUTGOING_DURATION,
            state.summary_out.clone(),
            state.phrases_out.clone(),
        )
    };
    let builds = state.shape_builds.clone();
    let id = if incoming { 2u64 } else { 1u64 };
    let canvas = memo(key, id, move || {
        let builds = builds.clone();
        let summary = summary;
        let phrases = phrases;
        canvas_with(move |size, _scale| {
            builds.set(builds.get() + 1);
            waveform_shape(&summary, &phrases, size, Mapping::Full { duration })
        })
    });

    let badge_fill = if incoming { COLOR_PANEL } else { COLOR_ACCENT };
    let badge_ink = if incoming { COLOR_MUTED } else { Color::srgb(0x171221) };
    let mut lane = col()
        .key(format!("{key}-lane"))
        .w_full()
        .h(LANE_HEIGHT)
        .radius(6.0)
        .clip_rounded(6.0)
        .fill(COLOR_STRIP)
        .border(1.0, COLOR_BORDER)
        .child(canvas.w_full().h_full())
        .child(
            row()
                .pin(Some(8.0), Some(5.0), Some(8.0), None)
                .gap(6.0)
                .items_center()
                .child(
                    el()
                        .px(5.0)
                        .py(1.0)
                        .radius(3.0)
                        .fill(badge_fill)
                        .child(
                            text(if incoming { "Next" } else { "Current" })
                                .font(tiny())
                                .color(badge_ink),
                        ),
                )
                .child(
                    text(match incoming {
                        true => "Track 02",
                        false => "Track 01",
                    })
                    .font(small())
                    .color(COLOR_TEXT),
                ),
        )
        .child(
            text(format_time(duration))
                .pin(None, Some(5.0), Some(8.0), None)
                .font(numeric())
                .color(COLOR_MUTED),
        );
    if !incoming {
        lane = lane.child(
            canvas_live(&state.live_playhead)
                .key(format!("{key}-playhead"))
                .absolute(0.0, 0.0)
                .w_full()
                .h_full(),
        );
    }
    let edit = state.edit;
    let (marker_a, marker_b) = if incoming {
        (edit.in_point, edit.in_point + edit.mix_length())
    } else {
        (edit.mix_point, edit.mix_end)
    };
    lane = lane
        .child(marker_line(
            format!("{key}-marker-mix"),
            (marker_a / duration) as f32,
            COLOR_ACCENT,
        ))
        .child(marker_line(
            format!("{key}-marker-end"),
            (marker_b / duration) as f32,
            COLOR_WARN,
        ));
    lane
}

fn marker_line(key: String, frac: f32, color: Color) -> El {
    el()
        .key(key)
        .absolute_frac(frac.clamp(0.0, 1.0), 0.0)
        .w(1.0)
        .h_full()
        .fill(Color { a: 0.85, ..color })
}

fn crossover_caption(state: &State) -> El {
    let edit = state.edit;
    let chip = if state.custom() {
        el()
            .key("transition-chip")
            .px(6.0)
            .py(1.0)
            .radius(3.0)
            .fill(COLOR_ACCENT_SOFT)
            .child(text("Custom").font(tiny()).color(COLOR_ACCENT))
    } else {
        el()
            .key("transition-chip")
            .px(6.0)
            .py(1.0)
            .radius(3.0)
            .fill(COLOR_PANEL)
            .child(text("Phrase plan").font(tiny()).color(COLOR_MUTED))
    };
    let bars = edit.mix_length() / BAR_SECONDS;
    row()
        .w_full()
        .gap(8.0)
        .items_center()
        .child(section_caption("Aligned crossover preview"))
        .child(
            text(format!(
                "mix {}–{} · in {} · {:.0} bars",
                format_time(edit.mix_point),
                format_time(edit.mix_end),
                format_time(edit.in_point),
                bars
            ))
            .font(numeric())
            .color(COLOR_MUTED),
        )
        .child(el().grow(1.0))
        .child(chip)
        .child(
            text(if state.active_drag.is_some() {
                "pointer captured"
            } else {
                "drag overlap / edges / incoming lane"
            })
            .font(tiny())
            .color(if state.active_drag.is_some() {
                COLOR_ACCENT
            } else {
                COLOR_DIM
            }),
        )
}

fn crossover_preview(state: &State, width: f32) -> El {
    let edit = state.edit;
    let (u0, u1) = state.timeline_window();
    let span = (u1 - u0).max(1e-6);
    let x_of = |u: f64| ((u - u0) / span) as f32;
    let mix_start = x_of(edit.mix_point).clamp(0.0, 1.0);
    let mix_end = x_of(edit.mix_end).clamp(0.0, 1.0);

    let out_canvas = {
        let summary = state.summary_out.clone();
        let phrases = state.phrases_out.clone();
        let builds = state.shape_builds.clone();
        memo(
            "wave-out",
            (
                1u64,
                OUTGOING_DURATION.to_bits(),
                u0.to_bits(),
                u1.to_bits(),
                0u64,
            ),
            move || {
                let builds = builds.clone();
                canvas_with(move |size, _scale| {
                    builds.set(builds.get() + 1);
                    waveform_shape(
                        &summary,
                        &phrases,
                        size,
                        Mapping::Window {
                            start: u0,
                            end: u1,
                            shift: 0.0,
                            duration: OUTGOING_DURATION,
                        },
                    )
                })
            },
        )
    };

    let drag_handle = move |kind: DragKind| {
        move |s: &mut State, d: &mut Drag, tx: &mut Tx| match d.phase {
            Phase::Down => s.begin_transition_drag(kind, width),
            Phase::Move => {
                if s.drag_transition(d.dx) {
                    tx.live_only();
                }
            }
            Phase::Up => s.end_transition_drag(d.dx, d.cancelled()),
        }
    };

    let outgoing_lane = col()
        .key("crossover-out-lane")
        .w_full()
        .h(LANE_HEIGHT)
        .radius(6.0)
        .clip_rounded(6.0)
        .fill(COLOR_STRIP)
        .border(1.0, COLOR_BORDER)
        .child(out_canvas.w_full().h_full())
        .child(lane_caption(
            "Outgoing",
            "Track 01",
            format!("{} · {:.0}s", format_time(OUTGOING_DURATION), OUTGOING_DURATION),
            false,
        ));

    let incoming_lane = col()
        .key("incoming-lane")
        .w_full()
        .h(LANE_HEIGHT)
        .radius(6.0)
        .clip_rounded(6.0)
        .fill(COLOR_STRIP)
        .border(1.0, COLOR_BORDER)
        .cursor(Cursor::Grab)
        .on_drag(drag_handle(DragKind::Incoming))
        .child(
            canvas_live(&state.live_incoming_wave)
                .key("wave-in")
                .w_full()
                .h_full(),
        )
        .child(lane_caption(
            "Incoming",
            "Track 02",
            format!(
                "in {} · {:.0}s",
                format_time(edit.in_point),
                INCOMING_DURATION
            ),
            true,
        ));

    let lanes = col()
        .key("crossover-lanes")
        .w_full()
        .gap(4.0)
        .child(outgoing_lane)
        .child(incoming_lane)
        .child(
            canvas_live(&state.live_crossover_overlay)
                .key("crossover-overlay")
                .absolute(0.0, 0.0)
                .w_full()
                .h_full(),
        )
        .child(
            canvas_live(&state.live_playhead)
                .key("crossover-playhead")
                .absolute(0.0, 0.0)
                .w_full()
                .h_full(),
        )
        .child(
            el()
                .key("overlap-block")
                .absolute_frac(mix_start, 0.0)
                .w_frac((mix_end - mix_start).max(0.001))
                .h(LANE_HEIGHT)
                .fill(Color::TRANSPARENT)
                .cursor(Cursor::Grab)
                .on_drag(drag_handle(DragKind::Move)),
        )
        .child(
            el()
                .key("overlap-left")
                .absolute_frac(mix_start, 0.0)
                .w(7.0)
                .h_full()
                .cursor(Cursor::ResizeEw)
                .hit_slop(4.0)
                .on_drag(drag_handle(DragKind::LeftEdge)),
        )
        .child(
            el()
                .key("overlap-right")
                .absolute_frac(mix_end, 0.0)
                .w(7.0)
                .h_full()
                .cursor(Cursor::ResizeEw)
                .hit_slop(4.0)
                .on_drag(drag_handle(DragKind::RightEdge)),
        );
    lanes
}

fn lane_caption(tag: &str, title: &str, right: String, incoming: bool) -> El {
    row()
        .pin(Some(8.0), Some(5.0), Some(8.0), None)
        .gap(6.0)
        .items_center()
        .child(
            el()
                .px(5.0)
                .py(1.0)
                .radius(3.0)
                .fill(if incoming { COLOR_PANEL } else { COLOR_ACCENT })
                .child(
                    text(tag)
                        .font(tiny())
                        .color(if incoming { COLOR_MUTED } else { Color::srgb(0x171221) }),
                ),
        )
        .child(text(title).font(small()).color(COLOR_TEXT))
        .child(el().grow(1.0))
        .child(text(right).font(numeric()).color(COLOR_MUTED))
}

fn lists_section(state: &State) -> El {
    row()
        .key("lists-row")
        .w_full()
        .grow(1.0)
        .gap(8.0)
        .items_stretch()
        .child(library_panel(state))
        .child(crate_panel(state))
        .child(queue_panel(state))
}

fn panel() -> El {
    col()
        .h_full()
        .grow(1.0)
        .min_w(0.0)
        .gap(2.0)
        .padding(6.0)
        .radius(6.0)
        .fill(COLOR_PANEL)
        .border(1.0, COLOR_BORDER)
}

fn panel_title(label: &str, detail: String) -> El {
    row()
        .w_full()
        .gap(6.0)
        .items_center()
        .pb(4.0)
        .child(text(label.to_uppercase()).font(heading()).color(COLOR_DIM))
        .child(el().grow(1.0))
        .child(text(detail).font(numeric()).color(COLOR_MUTED))
}

fn library_panel(state: &State) -> El {
    let version = (state.library.clone(), state.selected.clone());
    let library = state.library.clone();
    let selected_ids = state.selected.clone();
    memo("library-panel", version, move || {
        library_panel_el(&library, &selected_ids)
    })
}

fn library_panel_el(library: &[usize], selected_ids: &[usize]) -> El {
    let mut panel = panel()
        .key("library-panel")
        .child(panel_title(
            "Library",
            format!("{} selected", selected_ids.len()),
        ));
    for (index, &id) in library.iter().enumerate() {
        panel = panel.child(library_row(index, id, selected_ids));
    }
    panel
}

fn library_row(index: usize, id: usize, selected_ids: &[usize]) -> El {
    let selected = selected_ids.contains(&id);
    row()
        .key(format!("lib-row-{id}"))
        .role("option")
        .focusable(true)
        .a11y_selected(selected)
        .w_full()
        .h(ROW_HEIGHT)
        .px(6.0)
        .gap(6.0)
        .items_center()
        .radius(4.0)
        .fill(if selected {
            COLOR_ACCENT_SOFT
        } else if index % 2 == 0 {
            COLOR_PANEL
        } else {
            COLOR_ROW_ALT
        })
        .border_sides(
            [0.0, 0.0, 0.0, if selected { 2.0 } else { 0.0 }],
            COLOR_ACCENT,
        )
        .cursor(Cursor::Grab)
        .on_press(move |s: &mut State, tx: &mut Tx| s.click_library(id, tx.mods()))
        .on_drag_payload(move |s: &State| {
            if !s.library.contains(&id) {
                return None;
            }
            let ids = if s.selected.contains(&id) {
                s.selected.clone()
            } else {
                vec![id]
            };
            Some(DragPayload::new(LibraryDrag { ids }))
        })
        .drag_preview_label("library rows")
        .on_payload_drag_start(move |s: &mut State, payload, _| {
            let count = payload
                .downcast_ref::<LibraryDrag>()
                .map_or(0, |drag| drag.ids.len());
            s.crate_hover = false;
            s.last_event = format!("drag {count} library row(s)");
        })
        .on_payload_drag_end(|s: &mut State, outcome, _| {
            s.crate_hover = false;
            s.drag_outcome = Some(format!("{outcome:?}"));
            s.last_event = format!("library drag end: {outcome:?}");
        })
        .child(text(track_label(id)).font(body()).color(COLOR_TEXT))
        .child(el().grow(1.0))
        .child(
            text(if selected { "selected" } else { "" })
                .font(tiny())
                .color(COLOR_ACCENT),
        )
}

fn crate_panel(state: &State) -> El {
    let version = (state.crate_ids.clone(), state.crate_hover);
    let crate_ids = state.crate_ids.clone();
    let crate_hover = state.crate_hover;
    memo("crate-target", version, move || {
        crate_panel_el(&crate_ids, crate_hover)
    })
}

fn crate_panel_el(crate_ids: &[usize], crate_hover: bool) -> El {
    let mut panel = col()
        .key("crate-target")
        .h_full()
        .grow(1.0)
        .min_w(0.0)
        .gap(2.0)
        .padding(6.0)
        .radius(6.0)
        .fill(if crate_hover {
            COLOR_ACCENT_SOFT
        } else {
            COLOR_PANEL
        })
        .border(
            1.0,
            if crate_hover {
                COLOR_ACCENT
            } else {
                COLOR_BORDER
            },
        )
        .accepts_payload(|_: &State, payload| payload.is::<LibraryDrag>())
        .on_payload_hover(|s: &mut State, hover: &PayloadHover, _tx: &mut Tx| match hover.phase() {
            PayloadHoverPhase::Enter | PayloadHoverPhase::Over => {
                s.crate_hover = true;
                let count = hover
                    .downcast_ref::<LibraryDrag>()
                    .map_or(0, |drag| drag.ids.len());
                s.last_event = format!("crate hover: {count} row(s)");
            }
            PayloadHoverPhase::Leave => {
                s.crate_hover = false;
            }
        })
        .on_payload_drop(
            |s: &mut State, payload: &DragPayload, _point: PointerEvent, _tx: &mut Tx| {
                if let Some(drag) = payload.downcast_ref::<LibraryDrag>() {
                    s.drop_crate(&drag.ids);
                }
            },
        )
        .child(panel_title(
            "Crate target",
            format!("{} tracks", crate_ids.len()),
        ));
    if crate_ids.is_empty() {
        panel = panel.child(
            text("Drop selected library rows here")
                .font(small())
                .color(COLOR_DIM),
        );
    } else {
        for &id in crate_ids {
            panel = panel.child(
                row()
                    .key(format!("crate-row-{id}"))
                    .w_full()
                    .h(26.0)
                    .px(5.0)
                    .items_center()
                    .radius(3.0)
                    .fill(COLOR_ROW_ALT)
                    .child(text(track_label(id)).font(small()).color(COLOR_TEXT)),
            );
        }
    }
    panel
}

fn queue_panel(state: &State) -> El {
    let version = (state.queue.clone(), state.queue_drop_hint);
    let queue = state.queue.clone();
    let drop_hint = state.queue_drop_hint;
    memo("queue-panel", version, move || {
        queue_panel_el(&queue, drop_hint)
    })
}

fn queue_panel_el(queue: &[usize], queue_drop_hint: Option<(usize, bool)>) -> El {
    let mut panel = panel()
        .key("queue-panel")
        .child(panel_title(
            "Queue",
            format!("{} rows", queue.len()),
        ));
    for (index, &id) in queue.iter().enumerate() {
        panel = panel.child(queue_row(index, id, queue_drop_hint));
    }
    panel
}

fn queue_row(index: usize, id: usize, queue_drop_hint: Option<(usize, bool)>) -> El {
    let (before, after) = match queue_drop_hint {
        Some((target, after)) if target == id => (!after, after),
        _ => (false, false),
    };
    row()
        .key(format!("queue-row-{id}"))
        .role("listitem")
        .w_full()
        .h(ROW_HEIGHT)
        .px(6.0)
        .gap(6.0)
        .items_center()
        .radius(4.0)
        .fill(if index % 2 == 0 {
            COLOR_PANEL
        } else {
            COLOR_ROW_ALT
        })
        .border_sides(
            [
                if before { 2.0 } else { 0.0 },
                0.0,
                if after { 2.0 } else { 0.0 },
                0.0,
            ],
            COLOR_ACCENT,
        )
        .cursor(Cursor::Grab)
        .on_drag_payload(move |s: &State| {
            s.queue
                .contains(&id)
                .then(|| DragPayload::new(QueueDrag { id }))
        })
        .drag_preview_label(format!("queue {}", track_label(id)))
        .on_payload_drag_start(move |s: &mut State, _payload, _| {
            s.queue_drop_hint = None;
            s.last_event = format!("drag {} from queue", track_label(id));
        })
        .on_payload_drag_end(|s: &mut State, outcome, _| {
            s.queue_drop_hint = None;
            s.drag_outcome = Some(format!("{outcome:?}"));
            s.last_event = format!("queue drag end: {outcome:?}");
        })
        .accepts_payload(|_: &State, payload| payload.is::<QueueDrag>())
        .on_payload_hover(move |s: &mut State, hover: &PayloadHover, _tx: &mut Tx| {
            match hover.phase() {
                PayloadHoverPhase::Enter | PayloadHoverPhase::Over => {
                    let after = hover
                        .point()
                        .is_some_and(|point| point.y >= ROW_HEIGHT * 0.5);
                    s.queue_drop_hint = Some((id, after));
                    s.last_event = format!(
                        "hover queue {} {}",
                        track_label(id),
                        if after { "after" } else { "before" }
                    );
                }
                PayloadHoverPhase::Leave => {
                    if s.queue_drop_hint.is_some_and(|(target, _)| target == id) {
                        s.queue_drop_hint = None;
                    }
                }
            }
        })
        .on_payload_drop(
            move |s: &mut State, payload: &DragPayload, point: PointerEvent, _tx: &mut Tx| {
                if let Some(drag) = payload.downcast_ref::<QueueDrag>() {
                    let after = point.y >= ROW_HEIGHT * 0.5;
                    s.drop_queue(drag.id, id, after);
                }
            },
        )
        .child(
            text("⋮⋮")
                .font(tiny())
                .color(COLOR_DIM),
        )
        .child(
            text(format!("{}. {}", index + 1, track_label(id)))
                .font(body())
                .color(COLOR_TEXT),
        )
        .child(el().grow(1.0))
        .child(text(format!("{}:00", 3 + id % 2)).font(numeric()).color(COLOR_MUTED))
}

fn footer(state: &State) -> El {
    let drag = state
        .active_drag
        .map(|drag| format!(" · {} drag ({:.0}px)", drag.kind.label(), drag.width))
        .unwrap_or_default();
    row()
        .key("footer")
        .w_full()
        .h(20.0)
        .gap(10.0)
        .items_center()
        .child(
            text(format!("Last: {}{drag}", state.last_event))
                .key("status-line")
                .font(small())
                .color(COLOR_MUTED),
        )
        .child(el().grow(1.0))
        .child(
            text(format!(
                "Ctrl/Cmd-click toggle · Shift-click range · drag rows to reorder or to Crate",
            ))
            .font(tiny())
            .color(COLOR_DIM),
        )
}

fn format_time(seconds: f64) -> String {
    let secs = seconds.max(0.0).round() as u64;
    format!("{}:{:02}", secs / 60, secs % 60)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QueueDrag {
    pub id: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LibraryDrag {
    pub ids: Vec<usize>,
}
