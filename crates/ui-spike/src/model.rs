//! Throwaway spike state and pure edit logic for the Phase 4 Rune capability test.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;

use rune::{Color, LineCap, LiveShape, Mods, Shape};

use crate::waveform::{Mapping, Phrase, playhead_shape, synth_phrases, synth_summary, waveform_shape};

pub const WINDOW_SIZE: (f32, f32) = (1280.0, 800.0);
pub const MIN_WINDOW_SIZE: (f32, f32) = (1100.0, 720.0);

pub const LIBRARY_IDS: [usize; 8] = [1, 2, 3, 4, 5, 6, 7, 8];
pub const INITIAL_QUEUE: [usize; 6] = [1, 2, 3, 4, 5, 6];

pub const BPM: f64 = 120.0;
pub const BEATS_PER_BAR: f64 = 4.0;
pub const BAR_SECONDS: f64 = BEATS_PER_BAR * 60.0 / BPM;
pub const LEAD_BARS: f64 = 8.0;
pub const LEAD_SECONDS: f64 = LEAD_BARS * BAR_SECONDS;
pub const OUTGOING_DURATION: f64 = 200.0;
pub const INCOMING_DURATION: f64 = 180.0;
pub const LANE_HEIGHT: f32 = 78.0;
pub const WAVE_DESIGN_WIDTH: f32 = 1256.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ViewMode {
    Strips,
    Crossover,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Geometry {
    pub mix_point: f64,
    pub mix_end: f64,
    pub in_point: f64,
}

pub const PLAN: Geometry = Geometry {
    mix_point: 64.0,
    mix_end: 80.0,
    in_point: 32.0,
};

impl Geometry {
    /// Visible crossover timeline, ±8 outgoing bars around the transition window.
    pub fn window(self) -> (f64, f64) {
        (
            self.mix_point - LEAD_SECONDS,
            self.mix_end + LEAD_SECONDS,
        )
    }

    /// Outgoing timeline second minus incoming track second.
    pub fn align(self) -> f64 {
        self.mix_point - self.in_point
    }

    pub fn mix_length(self) -> f64 {
        self.mix_end - self.mix_point
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DragKind {
    Move,
    LeftEdge,
    RightEdge,
    Incoming,
}

impl DragKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Move => "move",
            Self::LeftEdge => "left edge",
            Self::RightEdge => "right edge",
            Self::Incoming => "incoming lane",
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct ActiveDrag {
    pub kind: DragKind,
    pub base: Geometry,
    #[cfg_attr(not(test), allow(dead_code))]
    pub current: Geometry,
    pub window: (f64, f64),
    pub width: f32,
}

fn overlay_shape(geometry: Geometry, window: (f64, f64)) -> Shape {
    let (u0, u1) = window;
    let span = (u1 - u0).max(1e-6);
    let fx = |sec: f64| ((sec - u0) / span) as f32 * 1000.0;
    let x0 = fx(geometry.mix_point);
    let x1 = fx(geometry.mix_end);
    let w = (x1 - x0).max(1.0);
    let block_h = 100.0 * LANE_HEIGHT / (2.0 * LANE_HEIGHT + 4.0);
    Shape::new()
        .view_box(1000.0, 100.0)
        .rect([x0, 0.0, w, block_h], COLOR_ACCENT_SOFT)
        .line([x0, 0.0], [x0, block_h], 1.0, LineCap::Butt, COLOR_ACCENT)
        .line([x0 + w, 0.0], [x0 + w, block_h], 1.0, LineCap::Butt, COLOR_ACCENT)
        .line([x0, 0.0], [x0 + w, 0.0], 1.0, LineCap::Butt, COLOR_ACCENT)
        .line([x0, block_h], [x0 + w, block_h], 1.0, LineCap::Butt, COLOR_ACCENT)
        .line([x0, 0.0], [x0, 100.0], 7.0, LineCap::Butt, COLOR_ACCENT)
        .line([x0 + w, 0.0], [x0 + w, 100.0], 7.0, LineCap::Butt, COLOR_ACCENT)
}

fn incoming_wave_shape(
    summary: &[[f32; 3]],
    phrases: &[Phrase],
    geometry: Geometry,
    window: (f64, f64),
) -> Shape {
    waveform_shape(
        summary,
        phrases,
        [WAVE_DESIGN_WIDTH, LANE_HEIGHT],
        Mapping::Window {
            start: window.0,
            end: window.1,
            shift: geometry.align(),
            duration: INCOMING_DURATION,
        },
    )
    .view_box(WAVE_DESIGN_WIDTH, LANE_HEIGHT)
}

/// Applies a pointer drag to the phrase plan, snapping to whole outgoing bars.
pub fn apply_drag(kind: DragKind, base: Geometry, delta_sec: f64) -> Geometry {
    let d = (delta_sec / BAR_SECONDS).round() * BAR_SECONDS;
    let len0 = base.mix_length();
    let min_len = BAR_SECONDS;
    let (u0, u1) = base.window();
    match kind {
        DragKind::Move => {
            let lo = (-base.mix_point)
                .max(u0 - base.mix_point)
                .max(-base.in_point);
            let hi = (OUTGOING_DURATION - base.mix_end)
                .min(u1 - base.mix_end)
                .min(INCOMING_DURATION - base.in_point - len0);
            let dd = d.clamp(lo, hi);
            Geometry {
                mix_point: base.mix_point + dd,
                mix_end: base.mix_end + dd,
                in_point: base.in_point + dd,
            }
        }
        DragKind::LeftEdge => {
            let lo = (-base.mix_point)
                .max(u0 - base.mix_point)
                .max(-base.in_point);
            let hi = len0 - min_len;
            let dd = d.clamp(lo, hi);
            Geometry {
                mix_point: base.mix_point + dd,
                mix_end: base.mix_end,
                in_point: base.in_point + dd,
            }
        }
        DragKind::RightEdge => {
            let lo = min_len - len0;
            let hi = (OUTGOING_DURATION - base.mix_end)
                .min(u1 - base.mix_end)
                .min(INCOMING_DURATION - base.in_point - len0);
            let dd = d.clamp(lo, hi);
            Geometry {
                mix_point: base.mix_point,
                mix_end: base.mix_end + dd,
                in_point: base.in_point,
            }
        }
        DragKind::Incoming => {
            let shift = d
                .min(base.in_point)
                .max(base.in_point + len0 - INCOMING_DURATION);
            Geometry {
                mix_point: base.mix_point,
                mix_end: base.mix_end,
                in_point: base.in_point - shift,
            }
        }
    }
}

pub fn click_library_row(
    selected: &mut Vec<usize>,
    anchor: &mut Option<usize>,
    library: &[usize],
    id: usize,
    mods: Mods,
) {
    if !library.contains(&id) {
        return;
    }
    if mods.shift {
        let Some(anchor_id) = *anchor else {
            *selected = vec![id];
            *anchor = Some(id);
            return;
        };
        let (Some(a), Some(b)) = (
            library.iter().position(|&x| x == anchor_id),
            library.iter().position(|&x| x == id),
        ) else {
            *selected = vec![id];
            *anchor = Some(id);
            return;
        };
        let (lo, hi) = (a.min(b), a.max(b));
        *selected = library[lo..=hi].to_vec();
    } else if mods.cmd || mods.ctrl {
        if let Some(pos) = selected.iter().position(|&x| x == id) {
            selected.remove(pos);
        } else {
            let pos = library.iter().position(|&x| x == id).unwrap_or(library.len());
            let insert = selected
                .iter()
                .position(|&x| {
                    library
                        .iter()
                        .position(|&y| y == x)
                        .is_some_and(|other| other > pos)
                })
                .unwrap_or(selected.len());
            selected.insert(insert, id);
        }
        *anchor = Some(id);
    } else {
        *selected = vec![id];
        *anchor = Some(id);
    }
}

pub fn move_queue_item(queue: &mut Vec<usize>, moved: usize, target: usize, after: bool) {
    if moved == target {
        return;
    }
    let Some(from) = queue.iter().position(|&x| x == moved) else {
        return;
    };
    if !queue.contains(&target) {
        return;
    }
    let item = queue.remove(from);
    let target_pos = queue
        .iter()
        .position(|&x| x == target)
        .expect("target remains after removing another row");
    let insert = (target_pos + usize::from(after)).min(queue.len());
    queue.insert(insert, item);
}

pub fn add_to_crate(crate_ids: &mut Vec<usize>, ids: &[usize], library: &[usize]) {
    for &id in ids {
        if library.contains(&id) && !crate_ids.contains(&id) {
            crate_ids.push(id);
        }
    }
}

pub fn track_label(id: usize) -> String {
    format!("Track {id:02}")
}

pub struct State {
    pub view_mode: ViewMode,
    pub animate: bool,
    pub playhead: f32,

    pub library: Vec<usize>,
    pub queue: Vec<usize>,
    pub selected: Vec<usize>,
    pub anchor: Option<usize>,
    pub crate_ids: Vec<usize>,

    pub queue_drop_hint: Option<(usize, bool)>,
    pub crate_hover: bool,
    pub last_event: String,
    pub drag_outcome: Option<String>,

    pub plan: Geometry,
    pub edit: Geometry,
    pub active_drag: Option<ActiveDrag>,

    pub summary_out: Arc<Vec<[f32; 3]>>,
    pub summary_in: Arc<Vec<[f32; 3]>>,
    pub phrases_out: Arc<Vec<Phrase>>,
    pub phrases_in: Arc<Vec<Phrase>>,
    pub shape_builds: Rc<Cell<u32>>,
    pub live_playhead: LiveShape,
    pub live_crossover_overlay: LiveShape,
    pub live_incoming_wave: LiveShape,
}

impl State {
    pub fn new(view_mode: ViewMode, animate: bool) -> Self {
        let playhead = 0.25;
        let summary_out = synth_summary(1, 1024);
        let summary_in = synth_summary(2, 1024);
        let phrases_out = synth_phrases(1, OUTGOING_DURATION);
        let phrases_in = synth_phrases(2, INCOMING_DURATION);
        let window = PLAN.window();
        let live_crossover_overlay = LiveShape::new(overlay_shape(PLAN, window));
        let live_incoming_wave = LiveShape::new(incoming_wave_shape(
            &summary_in,
            &phrases_in,
            PLAN,
            window,
        ));
        Self {
            view_mode,
            animate,
            playhead,
            library: LIBRARY_IDS.to_vec(),
            queue: INITIAL_QUEUE.to_vec(),
            selected: vec![1],
            anchor: Some(1),
            crate_ids: Vec::new(),
            queue_drop_hint: None,
            crate_hover: false,
            last_event: "ready".to_string(),
            drag_outcome: None,
            plan: PLAN,
            edit: PLAN,
            active_drag: None,
            summary_out,
            summary_in,
            phrases_out,
            phrases_in,
            shape_builds: Rc::new(Cell::new(0)),
            live_playhead: LiveShape::new(playhead_shape(playhead)),
            live_crossover_overlay,
            live_incoming_wave,
        }
    }

    pub fn custom(&self) -> bool {
        self.edit != self.plan
    }

    pub fn timeline_window(&self) -> (f64, f64) {
        self.active_drag
            .map(|drag| drag.window)
            .unwrap_or_else(|| self.edit.window())
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub fn visible_geometry(&self) -> Geometry {
        self.active_drag.map_or(self.edit, |drag| drag.current)
    }

    fn sync_live_shapes(&self) {
        let geometry = self.edit;
        let window = geometry.window();
        self.live_crossover_overlay
            .set(overlay_shape(geometry, window));
        self.live_incoming_wave.set(incoming_wave_shape(
            &self.summary_in,
            &self.phrases_in,
            geometry,
            window,
        ));
    }

    pub fn reset_edit(&mut self) {
        self.edit = self.plan;
        self.sync_live_shapes();
        self.last_event = "transition reset".to_string();
    }

    pub fn click_library(&mut self, id: usize, mods: Mods) {
        click_library_row(
            &mut self.selected,
            &mut self.anchor,
            &self.library,
            id,
            mods,
        );
        self.last_event = format!(
            "select {}: {} selected",
            track_label(id),
            self.selected.len()
        );
    }

    pub fn drop_queue(&mut self, moved: usize, target: usize, after: bool) {
        move_queue_item(&mut self.queue, moved, target, after);
        self.queue_drop_hint = None;
        self.last_event = format!(
            "{} -> queue {} {}",
            track_label(moved),
            if after { "after" } else { "before" },
            track_label(target)
        );
    }

    pub fn drop_crate(&mut self, ids: &[usize]) {
        add_to_crate(&mut self.crate_ids, ids, &self.library);
        self.crate_hover = false;
        self.last_event = format!("crate now has {} rows", self.crate_ids.len());
    }

    pub fn begin_transition_drag(&mut self, kind: DragKind, width: f32) {
        let window = self.timeline_window();
        self.active_drag = Some(ActiveDrag {
            kind,
            base: self.edit,
            current: self.edit,
            window,
            width,
        });
        self.last_event = format!("drag {} down", kind.label());
    }

    pub fn drag_transition(&mut self, dx: f32) -> bool {
        let Some(active) = self.active_drag else {
            return false;
        };
        let span = active.window.1 - active.window.0;
        let delta_sec = f64::from(dx) / f64::from(active.width.max(1.0)) * span;
        let next = apply_drag(active.kind, active.base, delta_sec);
        self.active_drag = Some(ActiveDrag {
            current: next,
            ..active
        });
        self.live_crossover_overlay
            .set(overlay_shape(next, active.window));
        if active.kind == DragKind::Incoming {
            self.live_incoming_wave.set(incoming_wave_shape(
                &self.summary_in,
                &self.phrases_in,
                next,
                active.window,
            ));
        }
        true
    }

    pub fn end_transition_drag(&mut self, dx: f32, cancelled: bool) {
        let Some(active) = self.active_drag.take() else {
            return;
        };
        if cancelled {
            self.edit = active.base;
            self.last_event = format!("drag {} cancelled", active.kind.label());
        } else {
            let span = active.window.1 - active.window.0;
            let delta_sec = f64::from(dx) / f64::from(active.width.max(1.0)) * span;
            self.edit = apply_drag(active.kind, active.base, delta_sec);
            self.last_event = format!("drag {} up", active.kind.label());
        }
        self.sync_live_shapes();
    }
}

pub const COLOR_BG: Color = Color { r: 0.055, g: 0.055, b: 0.063, a: 1.0 };
pub const COLOR_PANEL: Color = Color { r: 0.102, g: 0.102, b: 0.110, a: 1.0 };
pub const COLOR_STRIP: Color = Color { r: 0.067, g: 0.067, b: 0.075, a: 1.0 };
pub const COLOR_BORDER: Color = Color { r: 0.169, g: 0.169, b: 0.192, a: 1.0 };
pub const COLOR_TEXT: Color = Color { r: 0.933, g: 0.929, b: 0.949, a: 1.0 };
pub const COLOR_MUTED: Color = Color { r: 0.635, g: 0.631, b: 0.675, a: 1.0 };
pub const COLOR_DIM: Color = Color { r: 0.435, g: 0.431, b: 0.478, a: 1.0 };
pub const COLOR_ACCENT: Color = Color { r: 0.714, g: 0.612, b: 1.0, a: 1.0 };
pub const COLOR_ACCENT_SOFT: Color = Color { r: 0.714, g: 0.612, b: 1.0, a: 0.16 };
pub const COLOR_ROW_ALT: Color = Color { r: 0.114, g: 0.114, b: 0.125, a: 1.0 };
pub const COLOR_WARN: Color = Color { r: 0.941, g: 0.714, b: 0.290, a: 1.0 };
