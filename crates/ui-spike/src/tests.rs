use rune::{Env, Key, KeyEvent, Mods, PhysicalInput, Runtime};

use crate::model::*;
use crate::view::{LibraryDrag, QueueDrag, view};
use crate::waveform::{Mapping, synth_phrases, synth_summary, waveform_shape};

fn make_rt(size: (f32, f32), mode: ViewMode) -> Runtime<State> {
    let mut rt = Runtime::new(
        State::new(mode, false),
        view,
        size,
        Env::new(true, 1.0),
    );
    rt.frame(0.0);
    rt.frame(0.0);
    rt
}

fn rect(rt: &Runtime<State>, key: &str) -> [f32; 4] {
    rt.elements()
        .into_iter()
        .find(|element| element.key.as_deref() == Some(key))
        .unwrap_or_else(|| panic!("missing element {key}"))
        .rect
}

fn center(rect: [f32; 4]) -> (f32, f32) {
    (rect[0] + rect[2] * 0.5, rect[1] + rect[3] * 0.5)
}

fn click_at(rt: &mut Runtime<State>, at: (f32, f32), mods: Mods) {
    rt.physical_input(PhysicalInput::Modifiers(mods));
    rt.pointer_move(at.0, at.1);
    rt.pointer_down(at.0, at.1);
    rt.pointer_up(at.0, at.1);
    rt.frame(1.0 / 60.0);
    rt.physical_input(PhysicalInput::Modifiers(Mods::NONE));
}

fn click_key(rt: &mut Runtime<State>, key: &str, mods: Mods) {
    let at = center(rect(rt, key));
    click_at(rt, at, mods);
}

fn drag_payload(rt: &mut Runtime<State>, from: (f32, f32), to: (f32, f32)) {
    rt.pointer_move(from.0, from.1);
    rt.pointer_down(from.0, from.1);
    rt.pointer_move(from.0 + 12.0, from.1 + 2.0);
    rt.frame(1.0 / 60.0);
    assert!(rt.is_app_dragging(), "payload drag should cross the threshold");
    rt.pointer_move(to.0, to.1);
    rt.frame(2.0 / 60.0);
    rt.pointer_up(to.0, to.1);
    rt.frame(3.0 / 60.0);
}

#[test]
fn scene_fits_both_target_sizes() {
    for size in [WINDOW_SIZE, MIN_WINDOW_SIZE] {
        for mode in [ViewMode::Strips, ViewMode::Crossover] {
            let rt = make_rt(size, mode);
            for key in [
                "spike-root",
                "header",
                "waveform-section",
                "lists-row",
                "library-panel",
                "crate-target",
                "queue-panel",
                "footer",
                "status-line",
            ] {
                assert!(rt.find(key).is_some(), "{size:?} {mode:?}: missing {key}");
            }
            let root = rect(&rt, "spike-root");
            assert!(root[0].abs() <= 0.5 && root[1].abs() <= 0.5, "{root:?}");
            assert!((root[2] - size.0).abs() <= 0.6, "{size:?} root {root:?}");
            assert!((root[3] - size.1).abs() <= 0.6, "{size:?} root {root:?}");
            for key in [
                "library-panel",
                "crate-target",
                "queue-panel",
                "footer",
            ] {
                let r = rect(&rt, key);
                assert!(
                    r[0] >= -0.5
                        && r[1] >= -0.5
                        && r[0] + r[2] <= size.0 + 0.5
                        && r[1] + r[3] <= size.1 + 0.5,
                    "{size:?} {mode:?} {key} out of window: {r:?}"
                );
            }
            match mode {
                ViewMode::Strips => {
                    let lane = rect(&rt, "wave-current");
                    assert!(
                        lane[2] > size.0 - 50.0,
                        "{size:?}: strip not full width: {lane:?}"
                    );
                }
                ViewMode::Crossover => {
                    for key in [
                        "wave-out",
                        "wave-in",
                        "overlap-block",
                        "overlap-left",
                        "overlap-right",
                        "incoming-lane",
                    ] {
                        assert!(rt.find(key).is_some(), "{size:?}: missing {key}");
                    }
                    let lanes = rect(&rt, "crossover-lanes");
                    assert!(
                        lanes[2] > size.0 - 50.0,
                        "{size:?}: crossover lanes not full width: {lanes:?}"
                    );
                }
            }
        }
    }
}

#[test]
fn multi_select_handles_cmd_and_shift_clicks() {
    let mut rt = make_rt(WINDOW_SIZE, ViewMode::Crossover);
    click_key(&mut rt, "lib-row-2", Mods::NONE);
    assert_eq!(rt.state.selected, vec![2]);

    click_key(&mut rt, "lib-row-4", Mods::CMD);
    assert_eq!(rt.state.selected, vec![2, 4]);
    click_key(&mut rt, "lib-row-5", Mods::CMD);
    assert_eq!(rt.state.selected, vec![2, 4, 5]);

    click_key(&mut rt, "lib-row-4", Mods::CTRL);
    assert_eq!(rt.state.selected, vec![2, 5]);

    click_key(&mut rt, "lib-row-4", Mods::NONE);
    assert_eq!(rt.state.selected, vec![4]);
    click_key(&mut rt, "lib-row-7", Mods::SHIFT);
    assert_eq!(rt.state.selected, vec![4, 5, 6, 7]);
    click_key(&mut rt, "lib-row-2", Mods::SHIFT);
    assert_eq!(rt.state.selected, vec![2, 3, 4]);
}

#[test]
fn queue_rows_reorder_with_in_app_drag_and_drop() {
    let mut rt = make_rt(WINDOW_SIZE, ViewMode::Crossover);
    assert_eq!(rt.state.queue, vec![1, 2, 3, 4, 5, 6]);

    let source = rect(&rt, "queue-row-1");
    let target = rect(&rt, "queue-row-4");
    let from = center(source);
    let to = (target[0] + target[2] * 0.5, target[1] + target[3] * 0.8);

    rt.pointer_move(from.0, from.1);
    rt.pointer_down(from.0, from.1);
    rt.pointer_move(from.0 + 12.0, from.1 + 2.0);
    rt.frame(1.0 / 60.0);
    assert!(rt.is_app_dragging());
    rt.pointer_move(to.0, to.1);
    rt.frame(2.0 / 60.0);
    assert_eq!(rt.state.queue_drop_hint, Some((4, true)));
    assert_eq!(rt.app_drag_hovered().as_deref(), Some("queue-row-4"));
    rt.pointer_up(to.0, to.1);
    rt.frame(3.0 / 60.0);

    assert_eq!(rt.state.queue, vec![2, 3, 4, 1, 5, 6]);
    assert_eq!(rt.state.drag_outcome.as_deref(), Some("Dropped"));
    assert!(rt.state.queue_drop_hint.is_none());

    let source = rect(&rt, "queue-row-6");
    let target = rect(&rt, "queue-row-2");
    let from = center(source);
    let to = (target[0] + target[2] * 0.5, target[1] + target[3] * 0.2);
    drag_payload(&mut rt, from, to);
    assert_eq!(rt.state.queue, vec![6, 2, 3, 4, 1, 5]);

    // Escape cancels a drag without moving the row.
    let source = rect(&rt, "queue-row-6");
    let target = rect(&rt, "queue-row-5");
    rt.pointer_move(source[0] + 20.0, source[1] + 10.0);
    rt.pointer_down(source[0] + 20.0, source[1] + 10.0);
    rt.pointer_move(source[0] + 40.0, source[1] + 10.0);
    rt.frame(4.0 / 60.0);
    rt.pointer_move(target[0] + 20.0, target[1] + target[3] * 0.8);
    rt.frame(5.0 / 60.0);
    rt.key(KeyEvent {
        key: Key::Escape,
        mods: Mods::NONE,
    });
    rt.frame(6.0 / 60.0);
    assert_eq!(rt.state.queue, vec![6, 2, 3, 4, 1, 5]);
    assert_eq!(rt.state.drag_outcome.as_deref(), Some("Escaped"));
}

#[test]
fn selected_library_rows_drag_to_crate_target() {
    let mut rt = make_rt(WINDOW_SIZE, ViewMode::Crossover);
    click_key(&mut rt, "lib-row-1", Mods::NONE);
    click_key(&mut rt, "lib-row-3", Mods::CMD);
    assert_eq!(rt.state.selected, vec![1, 3]);

    let source = rect(&rt, "lib-row-3");
    let target = rect(&rt, "crate-target");
    let from = center(source);
    let to = center(target);
    rt.pointer_move(from.0, from.1);
    rt.pointer_down(from.0, from.1);
    rt.pointer_move(from.0 + 12.0, from.1 + 2.0);
    rt.frame(1.0 / 60.0);
    rt.pointer_move(to.0, to.1);
    rt.frame(2.0 / 60.0);
    assert!(rt.state.crate_hover, "crate target must highlight while hovering");
    assert_eq!(rt.app_drag_hovered().as_deref(), Some("crate-target"));
    let payload_ids = match rt.active_app_drag() {
        Some(info) => info
            .payload()
            .downcast_ref::<LibraryDrag>()
            .map(|drag| drag.ids.clone()),
        None => None,
    };
    assert_eq!(payload_ids, Some(vec![1, 3]));
    rt.pointer_up(to.0, to.1);
    rt.frame(3.0 / 60.0);

    assert_eq!(rt.state.crate_ids, vec![1, 3]);
    assert_eq!(rt.state.drag_outcome.as_deref(), Some("Dropped"));
    assert!(!rt.state.crate_hover);

    // Dropping the same selection again deduplicates the crate.
    let from = center(rect(&rt, "lib-row-1"));
    let to = center(rect(&rt, "crate-target"));
    drag_payload(&mut rt, from, to);
    assert_eq!(rt.state.crate_ids, vec![1, 3]);

    // Dragging an unselected row carries that row alone.
    let from = center(rect(&rt, "lib-row-5"));
    let to = center(rect(&rt, "crate-target"));
    drag_payload(&mut rt, from, to);
    assert_eq!(rt.state.crate_ids, vec![1, 3, 5]);
}

#[test]
fn apply_drag_snaps_to_bars_and_clamps_to_track_bounds() {
    let moved = apply_drag(DragKind::Move, PLAN, 4.8);
    assert_eq!(
        moved,
        Geometry {
            mix_point: 68.0,
            mix_end: 84.0,
            in_point: 36.0
        }
    );

    // Move is clamped to the ±8-bar window frozen at drag start.
    let clamped = apply_drag(DragKind::Move, PLAN, 100.0);
    assert_eq!(clamped.mix_point, 80.0);
    assert_eq!(clamped.mix_end, 96.0);

    let left = apply_drag(DragKind::LeftEdge, PLAN, 2.1);
    assert_eq!(left.mix_point, 66.0);
    assert_eq!(left.in_point, 34.0);
    assert_eq!(left.mix_end, PLAN.mix_end);

    // Left edge stops at one bar of overlap.
    let min_left = apply_drag(DragKind::LeftEdge, PLAN, 100.0);
    assert_eq!(min_left.mix_length(), BAR_SECONDS);

    // Right edge moves only the mix end, minimum one bar.
    let right = apply_drag(DragKind::RightEdge, PLAN, -2.1);
    assert_eq!(right.mix_end, 78.0);
    assert_eq!(right.mix_point, PLAN.mix_point);
    assert_eq!(
        apply_drag(DragKind::RightEdge, PLAN, -100.0).mix_end,
        PLAN.mix_point + BAR_SECONDS
    );

    // Incoming lane slides the cue point only.
    let incoming = apply_drag(DragKind::Incoming, PLAN, -4.1);
    assert_eq!(incoming.mix_point, PLAN.mix_point);
    assert_eq!(incoming.mix_end, PLAN.mix_end);
    assert_eq!(incoming.in_point, 36.0);
}

#[test]
fn crossover_move_handle_keeps_pointer_capture_outside_control() {
    let mut rt = make_rt(WINDOW_SIZE, ViewMode::Crossover);
    let lanes_width = rect(&rt, "crossover-lanes")[2];
    let block = rect(&rt, "overlap-block");
    let start = center(block);
    let dx = lanes_width * 0.25;

    rt.pointer_move(start.0, start.1);
    rt.pointer_down(start.0, start.1);
    rt.frame(1.0 / 60.0);
    rt.check_live_only(false);
    let commits_before = rt.stats.commits;
    rt.pointer_move(start.0 + dx * 0.2, start.1 + 4.0);
    rt.frame(1.5 / 60.0);
    assert_eq!(
        rt.stats.commits, commits_before,
        "live-only drag moves must not rebuild the view"
    );
    let active = rt.state.active_drag.expect("block down starts a drag");
    assert_eq!(active.kind, DragKind::Move);
    assert!(
        (active.width - lanes_width).abs() <= 0.6,
        "timeline width {} vs layout {lanes_width}",
        active.width
    );

    // Move past the overlap block's right edge, below both lanes, and leave the window.
    rt.pointer_move(start.0 + dx, start.1 + 300.0);
    rt.frame(2.0 / 60.0);
    assert!(rt.pointer_captured(), "pointer capture must survive leaving the handle");
    let expected = apply_drag(
        DragKind::Move,
        PLAN,
        f64::from(dx) / f64::from(lanes_width) * 48.0,
    );
    assert_eq!(rt.state.visible_geometry(), expected);
    assert_eq!(rt.state.edit, PLAN);
    assert!(!rt.state.custom());
    rt.pointer_leave();
    rt.pointer_move(start.0 + dx * 0.75, start.1);
    rt.frame(2.5 / 60.0);
    assert!(rt.pointer_captured(), "pointer leave must not end a captured drag");
    let expected = apply_drag(
        DragKind::Move,
        PLAN,
        f64::from(dx * 0.75) / f64::from(lanes_width) * 48.0,
    );
    assert_eq!(rt.state.visible_geometry(), expected);

    rt.pointer_up(start.0 + dx * 0.75, start.1);
    rt.frame(3.0 / 60.0);
    assert!(rt.state.active_drag.is_none());
    assert!(!rt.pointer_captured());
    assert_eq!(rt.state.edit, expected);
    assert!(rt.state.custom());

    assert!(rt.find("reset-transition").is_some());
    click_key(&mut rt, "reset-transition", Mods::NONE);
    assert_eq!(rt.state.edit, PLAN);
    assert!(!rt.state.custom());
    assert!(rt.find("reset-transition").is_none());
}

#[test]
fn crossover_edges_and_incoming_lane_have_capture_and_escape_restores() {
    let mut rt = make_rt(WINDOW_SIZE, ViewMode::Crossover);
    let lanes_width = rect(&rt, "crossover-lanes")[2];

    // Left edge grip: drag far outside, then Escape cancels and restores the base geometry.
    let grip = rect(&rt, "overlap-left");
    let start = center(grip);
    rt.pointer_move(start.0, start.1);
    rt.pointer_down(start.0, start.1);
    rt.frame(1.0 / 60.0);
    assert_eq!(
        rt.state.active_drag.map(|drag| drag.kind),
        Some(DragKind::LeftEdge)
    );
    let dx = -lanes_width * 0.15;
    rt.pointer_move(start.0 + dx, start.1 - 100.0);
    rt.frame(2.0 / 60.0);
    assert!(rt.pointer_captured());
    assert_ne!(rt.state.visible_geometry(), PLAN);
    assert_eq!(
        rt.state.visible_geometry(),
        apply_drag(
            DragKind::LeftEdge,
            PLAN,
            f64::from(dx) / f64::from(lanes_width) * 48.0
        )
    );
    rt.key(KeyEvent {
        key: Key::Escape,
        mods: Mods::NONE,
    });
    rt.frame(3.0 / 60.0);
    assert_eq!(rt.state.edit, PLAN);
    assert!(!rt.state.custom());
    assert!(rt.state.active_drag.is_none());
    rt.pointer_up(start.0 + dx, start.1 - 100.0);
    rt.frame(4.0 / 60.0);
    assert_eq!(rt.state.edit, PLAN);

    // Right edge grip.
    let grip = rect(&rt, "overlap-right");
    let start = center(grip);
    rt.pointer_move(start.0, start.1);
    rt.pointer_down(start.0, start.1);
    rt.frame(5.0 / 60.0);
    assert_eq!(
        rt.state.active_drag.map(|drag| drag.kind),
        Some(DragKind::RightEdge)
    );
    let dx = lanes_width * 0.1;
    rt.pointer_move(start.0 + dx, start.1);
    rt.frame(6.0 / 60.0);
    assert_eq!(
        rt.state.visible_geometry(),
        apply_drag(
            DragKind::RightEdge,
            PLAN,
            f64::from(dx) / f64::from(lanes_width) * 48.0
        )
    );
    rt.pointer_up(start.0 + dx, start.1);
    rt.frame(7.0 / 60.0);
    assert_eq!(
        rt.state.edit,
        apply_drag(
            DragKind::RightEdge,
            PLAN,
            f64::from(dx) / f64::from(lanes_width) * 48.0
        )
    );

    // Incoming lane drag starting outside the overlap block and leaving the window.
    rt.state.reset_edit();
    let lane = rect(&rt, "incoming-lane");
    let start = (lane[0] + lane[2] * 0.1, lane[1] + lane[3] * 0.5);
    rt.pointer_move(start.0, start.1);
    rt.pointer_down(start.0, start.1);
    rt.frame(8.0 / 60.0);
    assert_eq!(
        rt.state.active_drag.map(|drag| drag.kind),
        Some(DragKind::Incoming)
    );
    let dx = -lanes_width * 0.1;
    rt.pointer_move(start.0 + dx, start.1 + 300.0);
    rt.frame(9.0 / 60.0);
    assert!(rt.pointer_captured());
    assert_eq!(
        rt.state.visible_geometry(),
        apply_drag(
            DragKind::Incoming,
            PLAN,
            f64::from(dx) / f64::from(lanes_width) * 48.0
        )
    );
    rt.pointer_move(start.0 + dx, start.1);
    rt.pointer_up(start.0 + dx, start.1);
    rt.frame(10.0 / 60.0);
    assert!(rt.state.custom());
}

#[test]
fn waveform_shape_and_memo_cache_hold_under_playhead_updates() {
    let summary = synth_summary(1, 1024);
    let phrases = synth_phrases(1, OUTGOING_DURATION);
    let shape = waveform_shape(
        &summary,
        &phrases,
        [1256.0, 78.0],
        Mapping::Full {
            duration: OUTGOING_DURATION,
        },
    );
    assert!(
        shape.ops.len() > 500,
        "expected ~3 rects per 4 pt column, got {} ops",
        shape.ops.len()
    );
    for width in [1256.0f32, 1076.0] {
        let cols = ((width / 4.0).ceil() as usize).max(8);
        let shape = waveform_shape(
            &summary,
            &phrases,
            [width, 78.0],
            Mapping::Full {
                duration: OUTGOING_DURATION,
            },
        );
        assert!(shape.ops.len() >= cols * 3, "too few rects at {width}");
    }

    let mut rt = make_rt(WINDOW_SIZE, ViewMode::Strips);
    let builds = rt.state.shape_builds.get();
    assert!(builds >= 2, "both overview strips should build their shape once");
    for step in 1..=8 {
        rt.update(|state, _| state.playhead = step as f32 / 10.0);
        rt.frame(1.0 / 60.0);
    }
    assert_eq!(
        rt.state.shape_builds.get(),
        builds,
        "moving the playhead must reuse the memoized waveform shapes"
    );
}

#[test]
fn synthetic_waveform_and_phrase_data_are_valid() {
    let summary = synth_summary(3, 256);
    assert_eq!(summary.len(), 256);
    for band in summary.iter() {
        for value in band {
            assert!(value.is_finite() && (0.0..=1.0).contains(value));
        }
    }
    let phrases = synth_phrases(1, OUTGOING_DURATION);
    assert!(!phrases.is_empty());
    for pair in phrases.windows(2) {
        assert!(pair[0].end <= pair[1].start + 1e-9, "phrases overlap");
        assert!(pair[0].start < pair[0].end);
    }
    assert!(QueueDrag { id: 1 } == QueueDrag { id: 1 });
    assert!(LibraryDrag { ids: vec![1] } == LibraryDrag { ids: vec![1] });
}
