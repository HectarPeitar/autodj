//! Throwaway Rune spike for Phase 4: row drag/reorder, list-to-target drag, multi-select
//! modifiers, captured pointer drags for crossover handles, and full-width 3-band waveforms.

#![forbid(unsafe_code)]

mod model;
mod view;
mod waveform;

#[cfg(test)]
mod tests;

use std::time::Duration;

use rune::{AppSpec, Tx};

use crate::model::{MIN_WINDOW_SIZE, State, ViewMode, WINDOW_SIZE};

fn initial() -> State {
    State::new(ViewMode::Crossover, false)
}

fn poll(state: &mut State, time: f64, tx: &mut Tx) -> bool {
    if !state.animate {
        return false;
    }
    state.playhead = ((time * 0.08).fract().abs()) as f32;
    state.live_playhead.set(crate::waveform::playhead_shape(state.playhead));
    tx.wake_after(Duration::ZERO);
    false
}

const SCENES: &[(&str, fn(&mut State))] = &[
    ("crossover", |state| {
        state.view_mode = ViewMode::Crossover;
        state.animate = false;
    }),
    ("strips", |state| {
        state.view_mode = ViewMode::Strips;
        state.animate = false;
    }),
    ("crossover_anim", |state| {
        state.view_mode = ViewMode::Crossover;
        state.animate = true;
    }),
    ("strips_anim", |state| {
        state.view_mode = ViewMode::Strips;
        state.animate = true;
    }),
];

fn main() {
    let spec = AppSpec::<State> {
        min_size: Some(MIN_WINDOW_SIZE),
        scenes: SCENES,
        poll: Some(poll),
        ..AppSpec::new("Phase 4 Rune Spike", WINDOW_SIZE, initial, view::view)
    };
    rune::run(spec);
}
