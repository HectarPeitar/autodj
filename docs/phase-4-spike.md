# Phase 4 Rune UI capability spike (#36)

Throwaway Rune window in `crates/ui-spike` to prove the Phase 4 interactive
surfaces and measure full-width waveform rendering before committing to the
product UI. Nothing in `crates/ui-rune` imports or depends on it.

```sh
cargo build -p autodj-ui-spike --offline
target/debug/autodj-ui-spike                    # interactive window
target/debug/autodj-ui-spike --scene strips     # full-width overview strips
target/debug/autodj-ui-spike --scene crossover  # aligned two-lane crossover + handles
target/debug/autodj-ui-spike --scene strips --snap /tmp/strips.png --size 1280x800
target/debug/autodj-ui-spike --scene crossover --snap /tmp/crossover.png --size 1100x720
```

Scenes: `crossover` (default), `strips`, `crossover_anim`, `strips_anim`.
`crossover_anim`/`strips_anim` drive a 60 Hz playhead through a `LiveShape`
update, matching a live telemetry stream.

## What worked

- **Multi-select (`Library`)**: `on_press` reading `Tx::mods()` separates plain,
  Ctrl/Cmd (`mods.cmd || mods.ctrl`) and Shift clicks on headless Linux and
  across Rune's platform folding. `Ctrl/Cmd` toggles a row, `Shift` selects the
  range from the last anchor. `on_press_with(Mods::…)` is also available and
  matches down-time modifier chords.
- **Row reorder (`Queue`)**: `on_drag_payload` on each row carries a typed
  `QueueDrag { id }`; each row is also a typed `on_payload_drop` target. The
  drop pointer event is in target-local points, so comparing `point.y` with
  half the row height chooses before/after. `on_payload_hover` reports
  Enter/Over/Leave and local points for an insertion line; `on_payload_drag_end`
  reports `Dropped`/`Escaped`/`Cancelled`. Escape cancels without moving the row.
- **List-to-target drag**: dragging a selected multi-row selection from
  `Library` carries `LibraryDrag { ids }` and drops onto the `Crate target`.
  Selection rows not dragged fall back to carrying just the pressed row. Hover
  highlights the target without stealing ordinary hits; repeated drops dedupe.
- **Captured crossover handles**: `on_drag` keeps delivering `Down`/`Move`/`Up`
  after the pointer leaves the handle, leaves the window or leaves the pointer
  position. `Drag::dx` is window travel independent of the moving element, and
  `Drag::cancelled()`/`escaped()` restore the base geometry. Four logical
  handles are proven: `overlap-block` moves the window, `overlap-left`/`right`
  resize, and `incoming-lane` slides the cue point.
- **Waveform rendering**: full-width 3-band bars, phrase bands, playhead,
  shadows/overlays and both layouts fit at 1280×800 and the 1100×720 minimum
  without overflow (`scene_fits_both_target_sizes`).

## Reusable waveform rendering approach

1. Downsample each track's 3-band summary once and build one **`Shape` per
   lane** at paint time: one rect for each of the three bands per column, at
   `4 pt` column pitch (~314 columns, ~942 rect ops at 1280×800), plus phrase
   band rects. Two full-width lanes render ~1.9–2.4k instances in the spike's
   window.
2. Keep that shape cached across view commits with
   `memo(key, version, || canvas_with(|size, _| …))`. `canvas_with` alone builds
   a fresh `ShapeBuilder` on every full view rebuild; the `memo` keeps the same
   node and its cached shape. On a window resize the builder sees the new size
   and rebuilds once.
3. Do **not** put the playhead, markers or drag preview in the cached shape.
   Bind them as overlays: `canvas_live(&LiveShape)` for the playhead and
   crossover overlay, `canvas_live` for the incoming waveform when its alignment
   changes, or `Live`/`LiveText` bindings for numeric/label updates. A
   `tx.live_only()` drag/playhead update then skips view rebuild and layout.
4. Memoize the library/crate/queue panels by their data versions so waveform
   state changes rebuild only the header/waveform/footer.

The spike uses a normalized `view_box(1000, 100)` overlay `Shape` for the
overlap block and edge grips, so drag updates need neither the window width nor
a view rebuild; the incoming lane shape uses a normalized `view_box` built at a
fixed design width and is updated through `LiveShape` during incoming-lane
drags.

## Measurements

Dev-profile (debug) build on WSL2/Linux, Rune `f8bb970`, headless offscreen
renderer, 60 fps budget 16.67 ms, `--frames 120`, no script unless noted. CPU
is Rune's headless frame CPU (update/layout/paint/encode).

| Scene | Size | Instances | CPU p50 | p95 | p99 | Over budget |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| `strips` (static) | 1280×800 | 2352 | 4.10 ms | 6.53 ms | 8.77 ms | 0 / 119 |
| `strips` (static) | 1100×720 | 2082 | 3.47 ms | 6.46 ms | 9.98 ms | 0 / 119 |
| `strips_anim` (live playhead) | 1280×800 | 2351 | 5.13 ms | 8.06 ms | 11.98 ms | 0 / 119 |
| `strips_anim` (live playhead) | 1100×720 | 2081 | 5.13 ms | 9.69 ms | 10.98 ms | 0 / 119 |
| `crossover` (static) | 1280×800 | 2429 | 3.14 ms | 4.71 ms | 5.41 ms | 0 / 119 |
| `crossover` (static) | 1100×720 | 2294 | 2.99 ms | 4.80 ms | 6.80 ms | 0 / 119 |
| `crossover_anim` (live playhead) | 1280×800 | 2428 | 5.03 ms | 8.41 ms | 10.72 ms | 0 / 119 |
| `crossover_anim` (live playhead) | 1100×720 | 2293 | 4.35 ms | 6.92 ms | 9.27 ms | 0 / 119 |

Full-width strip and preview draws stay well under the 60 fps budget at both
target sizes; a 60 Hz live `LiveShape` playhead adds ~1–2 ms and also stays
under budget.

Scripted pointer drags (`--duration 2.2 --fps 60`, 132 frames: block move,
incoming lane, left edge, right edge) were measured in the same debug build:
drag frames cost p50 ~15–20 ms / p95 ~21–29 ms, with a no-op pointer drag
baseline already p95 ~22 ms (debug pointer hit-testing plus forced full-frame
rendering). Reproduce with the committed script:

```sh
target/debug/autodj-ui-spike --scene crossover \
  --script crates/ui-spike/scripts/drag.json --duration 2.2 --fps 60 --size 1280x800
```

In the plain headless `Runtime` (no GPU encode), a live-only block drag averages
7.8 ms/frame versus 8.7 ms idle and makes zero view commits during the drag
(`tests::crossover_move_handle_keeps_pointer_capture_outside_control` asserts
the commit count). The spike therefore uses `tx.live_only()` + `LiveShape` for
drag moves; it does not rebuild the 3-band `Shape` or the view during a drag,
and events are applied once on pointer-up. Release/real-window timing on Windows
should be rechecked with the product shell (the debug headless numbers overstate
the cost; the drag path adds no view/commit work).

## Rune API gaps and workarounds

- **Default layout motion springs reordered rows.** Keyed rows that move in a
  flex column animate their layout frame over several frames. Local pointer
  coordinates on `on_payload_hover`/`on_payload_drop` are computed from the last
  drawn rect, so a second drag started while the previous reorder is still
  settling sees stale row geometry and can pick the wrong before/after side
  (a minimal headless repro: reorder two keyed rows, start another drag
  immediately and compare `PointerEvent::y` with half the row height; it
  differs from target layout until the spring settles). Workaround: put
  `.motion(Spring::NONE)` (or `frame_motion(Anim::INSTANT)`) on the reorder
  list subtree. The spike does this on its root.
- **`canvas_with` cache does not survive a full view rebuild by itself.**
  `ShapeBuilder::same_for_reuse` only reuses a builder by pointer/LiveShape
  identity; building a fresh `canvas_with` in each view rebuild mounts a fresh
  builder and loses the cached shape. Wrap it in `memo(id, version, …)` (as
  above) or use `canvas_live`/`canvas_with_live`.
- **`memo(id, …)` takes over its root element's key** (debug warning if the
  root was keyed differently). Use the lookup key as the memo id.
- **`Tx::mods()` is live when the press handler runs**, not press-time state.
  For down-time chords use `El::on_press_with(Mods::…)`; for drags use
  `Drag::press_mods()`. Standard Ctrl/Cmd-click held through release works with
  `on_press` + `Tx::mods()`.
- **`Tx::live_only()` only skips the view if its output would not change.**
  Keep changing drag geometry in `State` fields the view does not read during
  the drag (or mirror it through `Live`/`LiveShape`); otherwise the debug
  self-check reports stale view output. The spike keeps the live preview in
  `ActiveDrag::current` + `LiveShape` and commits the final `edit` on pointer-up.
- **`LiveShape` updates from `poll` do not mark `Runtime::frame` as animating.**
  Pair them with `tx.wake_after(Duration::ZERO)` when continuously animating so
  the host keeps scheduling frames; headless `--frames`/`--snap --at` still
  renders the updated live shape.

## Upstream status

No blocking Rune defect found: drag capture, in-app payload drops, modifier
clicks and `Shape`/`LiveShape` rendering all work with the workarounds above.
No upstream issue is filed for the party build; the local workarounds are
recorded in `compat/UPSTREAM.md`.

This crate is a throwaway spike: do not import its state/edit logic into
`ui-rune`, and delete it once the Phase 4 UI has its own coverage.
