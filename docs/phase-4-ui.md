# Phase 4: Rune UI — settled design

Status: settled by the product grill; Phase 4 implementation is in progress
(the persistent Library slice landed in #26). This document is the reference
for Phase 4 work; `GLOSSARY.md` holds the domain terms and
`docs/adr/0004-crates-and-explicit-queue.md` records the main shift.

## 1. Model

- **Library (Engine, persistent)**: imported tracks, their analysis, waveform
  summaries, cover art and **Crates**. Imports add tracks to the Library only;
  analysis runs automatically and reuses stored features instead of re-analysing
  on later launches.
- **Crate (Engine, persistent)**: named, flat, unordered set of Library tracks;
  a track appears at most once per crate and may be in any number of crates.
  Crates are prepared ahead of time and never change a Session. Stored with
  openDJ's crate API (`PlaylistKind::Crate`), not a new store.
- **Queue (Brain, Session)**: the ordered list of upcoming tracks, built
  explicitly by the operator from the Library or Crates. The Brain owns the
  Queue, Pins, ordered state and transition policy.
- **Pool (Brain, Session)**: the Session's tracks: the Queue when Play starts,
  the current track, tracks already played and tracks later added to the Queue.
  Nothing enters the Pool from a Crate without an explicit operator action
  (`+ Queue`, `Queue crate`, track or crate drag, or Play with an empty Queue
  and an open Crate).
- **Session**: one run, no session file. The Library and Crates persist across
  launches; Queue, Pins and the current/next pair start fresh.
- **Queue end behaviour**: setting, default **Repeat**; **Stop** ends the
  Session when the Queue drains. Repeat starts a fresh Pass over the tracks
  already played in the Session, reordered from scratch with Pins cleared.
  Never pulls unplayed tracks from Crates.

### Queue construction and ordering rules

- **Adds**: `+ Queue` (single analysed track, also double-click), `Queue crate`
  and dragging a track or selection, or a Crate, onto the Queue (analysed
  tracks only). They insert
  directly below the latest Pin (highest pinned index), ahead of existing rows
  there; with no Pins they append at the end. New rows are **unpinned**;
  duplicate tracks are skipped; unanalysed/failed tracks are skipped with a
  visible skipped count and cannot be added directly (`+ Queue` disabled with
  "Songs need to be analysed before they can be added to the queue").
- **Pins**:
  - Before Play only a track dragged to position 0 is pinned: the opener and
    the starting point of the Energy-aware ordering calculation.
  - While playing, dragging a queued row to a new position pins it there.
    Manual drags can cross or overwrite Pins; existing Pins shift with their
    rows.
  - The latest Pin is the pinned row with the highest position. Rows up to and
    including the latest Pin keep their slots under ordering; only the rows
    after the latest Pin are reordered. With no Pins, the whole Queue is
    reorderable.
  - Removing a row shifts Pin positions; removing a pinned row unpins it.
- **Ordered / unordered**:
  - While stopped, any `+ Queue`, `Queue crate`, crate drag, remove, move or
    planned-length change marks the Queue **unordered**. The Queue is unordered
    when empty.
  - `Order queue` (Queue header) orders immediately with Energy aware and marks
    the Queue ordered. It needs at least two analysed queued tracks.
  - **Play** (Start Automix):
    - Empty Queue + a Crate view open: seed the Queue from that Crate's
      analysed tracks (same as `Queue crate`), then continue as unordered.
    - Empty Queue + `All tracks` view: Play unavailable with a warning (open a
      Crate or add tracks to the Queue).
    - Queue unordered: show the ordering dialog, order, then start.
    - Queue ordered: start immediately.
    - Needs at least two analysed tracks in the Queue; otherwise reject with a
      warning.
  - While playing, queue edits reorder only the rows after the latest Pin
    immediately; no dialog. Repeat passes reorder automatically from scratch.
  - Crates are decoupled from the Queue at all times: adding, removing,
    renaming or deleting a Crate never changes the Queue (including the Crate a
    Queue was seeded from).
- **Queue end**:
  - Planned set length set: choose the natural track end closest to the target
    (from the ordered Queue and Repeat passes) regardless of Queue end
    behaviour; drop upcoming Queue entries once the current track is the final
    one and let it play out — no hard cut.
  - Otherwise when the Queue drains: **Repeat** (default) starts a fresh Pass
    over the tracks already played in this Session (auto-advancing to the first
    track) or **Stop** ends the Session. Setting persists across launches and
    lives in the Brain's small settings file; changed in Settings dialog.
- **Queue runout timer**: approximate time until the Queue drains, labelled
  `~`: remaining time of the current track plus the sum of queued track
  durations, minus one overlap estimate per transition (current→first queued and
  between queued pairs). The current→next transition uses the armed plan's
  actual overlap when known; every other transition uses a default 15 s. Clamp
  at zero. Shown in the Queue panel header (`Ends in ~1:23:45 · N tracks`).
  It is separate from the middle transport timer: when a planned set length is
  set, the transport shows the planned-set countdown (`Set ends in 0:29:59`)
  instead, updated from `session_live`. In Repeat mode the Queue runout counts
  until the current pass's Queue drains. When the planned set length is set,
  the Brain compares the current track's natural end with the candidate next
  track's end (using the actual MixPlan or the Engine Default fade) and stops
  arming further tracks when the current end is closer to the target; the
  final track plays out and the Session ends on `track_finished`.

### Manual crossover adjustment (v1)

- Applies to phrase plans while a transition is armed and before it starts;
  Default fade adjustment is deferred to Phase 5.5 and is not part of v1.
- The outgoing track is the fixed, running reference and is never moved. The
  operator drags the overlap block or either marker edge to move/resize the
  transition window, or drags the incoming lane to slide the incoming track
  relative to outgoing (changing the incoming cue point and alignment).
- Phrase-plan adjustments snap to whole outgoing bars and clamp to track
  bounds, a minimum overlap and the current playback position.
- Custom state replaces the chip's plan wording with `Custom`, shows
  `manual override` in the transition status and reveals `Reset` to restore
  the automatic phrase plan. Brain validates and re-arms Engine with the
  adjusted `MixPlan`, logs the override, and clears it on Reset, Next, re-plan
  or a new pair.

## 2. UI layout

One dark window, roughly 1280×800 (min ~1100×720), openDJ-inspired: near-black
`#0e0e10` background, `#1a1a1c` panels, flat borders, alternating rows, lilac
accent `#b69cff`, tabular numerals for times/BPM/keys, condensed uppercase
section titles. Built from a small `Kit` derived from that palette on top of
`rune-kit`.

```text
┌ top bar ──────────────────────────────────────────────────────────────┐
│ ⚙                         autodj              MASTER [—] VU L/R        │
├ waveform area ────────────────────────────────────────────────────────┤
│ current + next overview strips: "Waveform pending" placeholder        │
│ aligned crossover preview deferred with waveform summaries            │
├ deck cards ───────────────────────────────────────────────────────────┤
│ [art] Title — Artist      3:12   124 BPM   8A   [waveform pending]    │
│ [art] Title — Artist      3:45   128 BPM   9A   [waveform pending]    │
├ transport row ────────────────────────────────────────────────────────┤
│        [Pause/Resume]  [Start Automix / Stop Automix]  [Next]        │
│        Planned set length: [Off ▾]    Set ends in ~…                 │
├ bottom: three columns ────────────────────────────────────────────────┤
│ Library rail         │ song list (+ search)        │ Queue            │
│ All tracks (N)       │ Title Artist Length BPM Key │ [Order queue]    │
│ Import files/folder  │ Energy Status               │ Ends in ~…·N     │
│ Crates               │ …                           │ rows, pins, lock │
│ + New crate          │                             │                  │
│ Warnings / logs      │                             │                  │
└───────────────────────────────────────────────────────────────────────┘
```

- **Top bar**: settings gear opens a minimal Settings dialog (Queue end
  behaviour Repeat/Stop, log folder, audio/engine status, versions). Centered
  app name. Until real Engine gain/meter data is wired, MASTER is a visibly
  disabled placeholder (`Master placeholder`, `aria_disabled`, neutral `—`
  gain readout and dimmed L/R VU segments); the settled `[Master] gain`
  control and stereo L/R VU meter land with that data.
- **Big waveforms**: the waveform area shows two overview strips (current and
  next preview). Until waveform summaries are wired, each strip shows its
  track header and a neutral `Waveform pending` placeholder instead of
  synthetic bars. The planned overview uses openDJ 3-band colours, phrase
  bands, playhead and mix markers; the aligned crossover preview while playing
  with an armed transition (outgoing fixed reference and incoming on a shared
  zoomed timeline around the transition, ±8 bars, shaded overlap column,
  ghosted pre-load/faded-out regions and overlap chip) is deferred with
  waveform rendering. The two waveform lanes are fixed slots (top and bottom):
  a track stays in its lane when a transition finishes, and the new next track
  takes the vacated lane while the Outgoing/Incoming roles move to the
  appropriate lanes.
- **Crossover adjustment**: while a phrase-plan transition is armed, the
  outgoing lane is fixed; drag the shaded overlap block or its edge grips to
  move/resize the transition window, or drag the incoming lane to slide the
  incoming track relative to outgoing. Phrase-plan edits snap to outgoing bars;
  `Custom` and `Reset` appear on the overlap chip. Default fade has no drag
  handles in v1; free (non-snapping) adjustment is Phase 5.5.
- **Deck cards** (current and next): album art (real cover or placeholder),
  title/artist, remaining time (current live from playback position; next from
  its Mix in (`in_point`) when armed/playing, else full track duration;
  formatted like live remaining, e.g. `-m:ss`), native analysed BPM between
  duration and key, Camelot key, and a mini-waveform area showing a neutral `Waveform pending`
  placeholder until waveform summaries are wired. The planned mini waveform
  uses phrase colours and two mix markers: current shows Mix point and Mix end;
  next shows Mix in and the overlap end mapped onto the next track's timeline;
  Default fade shows its window; no markers when no transition is armed. A
  white playhead follows the current track; the next card's playhead starts on
  its Mix in line and advances to the overlap end during the crossover, so
  both deck cards show a moving playhead while mixing. The two cards are fixed
  slots (left and right): a track stays in its card across a transition, the
  new next track takes the vacated card, and only the Current/Next badges swap;
  the incoming card carries on into its Current role without rebuilding.
- **Transport row**: centered `[Pause/Resume] [Start Automix / Stop] [Next]`.
  Stop while playing asks "End the session? Music fades out."; confirming
  fades out and returns the window to the stopped state ready for another
  Session. Start is disabled with the Brain's warning when gated. Planned set length dropdown
  (`Off / 30 min / 1 h / 1.5 h / 2 h / Custom…`) sits with the transport; when
  a planned set length is set the planned-set countdown sits beside it.
  Stop/Start primary; Next available while playing.
- **Bottom left — Library rail**: `All tracks (N)`, import buttons (Add songs,
  Add folder), flat `Crates` list, `+ New crate`, session warnings/errors count
  and log folder link. Selecting All tracks or a Crate switches the middle list
  (`All tracks` is the default on launch).
- **Bottom middle — song list**: header shows the active view's total
  duration and track count (for example `47:48 · 11 tracks`, summed across the
  crate when a Crate is open). Columns Title, Artist, Length, BPM, Key,
  Energy, Status (Analysed / Analysing n% / Failed / Unanalysed) with title
  fallback to file stem. Client-side search on title/artist and click-to-sort
  headers. Row highlight multi-select: single click selects, Ctrl/Cmd-click
  toggles, Shift-click selects a range; no checkboxes. Drag selected rows onto
  a Crate in the left rail; toolbar `Add to crate ▾` on the selection; `Add
  selected to new crate…` prompts a name and creates a crate with the
  selection; in a Crate view, `Remove selected from crate` and a row ✕. Drag a
  Crate row onto the Queue to queue all its analysed tracks. Row action
  `+ Queue` (double-click too) appends per the insertion rule; tracks already in
  the Queue are dimmed; unanalysed/failed rows have `+ Queue` disabled with the
  reason text; Re-analyse is offered on unanalysed, analysed and failed rows
  (hidden while a track is analysing).
- **Bottom right — Queue panel**: header with "Queue", the Queue runout timer
  and track count (`Ends in ~… · N tracks`), ordered/unordered badge and
  `Order queue` button. Rows use the openDJ
  Automix-style layout: album art (placeholder tile until cover art is wired),
  title/artist, BPM, key, energy and duration, with position/drag handle, pin
  marker and lock icon for the Preload-locked next track; drag to reorder/pin,
  ✕ to remove (locked row refuses). Drag a track, selection, or Crate from the
  Library or rail onto the panel to append. Empty state hint explains how to
  add tracks.
- **Ordering dialog** (modal, shown when Play is pressed with an unordered
  Queue): title "Ordering the queue…", message "Energy aware ordering needs to
  finish before playback can start.", indeterminate progress bar, Cancel
  button. Stays visible at least ~0.5 s so it does not flash; closes and starts
  playback when ordering completes; Cancel cancels the Play and remains
  stopped.
- **Other**: close confirmation while playing; link-loss error screen ("Music
  stopped: …"); warnings/errors/fallback reason surfaced from snapshots;
  headless Rune fixtures for idle, analysing, ordered/unordered, ordering
  dialog, playing/locked, custom override and error states.

## 3. Tempo, key and transitions

- **Keylock on** for both decks always; tempo changes never alter the key.
- **Beatmatching** is one-shot `beatsync` at the Mix point, allowed within ±8%;
  otherwise Default fade. Harmonic ordering uses the Camelot rule already in
  the Brain: same key (0 steps), ±1 same ring/letter, or same number with the
  other letter (1 step); Fuzzy remains unused by Energy aware.
- **Tempo reset**: when a transition finishes, the incoming deck's tempo creeps
  back to its own BPM at 0.5%/s through openDJ `rate_reset` (up to ~16 s at
  ±8%); `rate_reset` is cleared before the next beat-match, and every track
  load resets the deck's rate to 0%.
- **Displayed BPM** on deck cards and lists is the native analysed BPM.
- Mix markers come from the armed transition status, which now carries both
  the outgoing window (`mix_point`, `mix_end`), the incoming window
  (`in_point`, incoming overlap end) and whether a manual override is active.
- **Manual crossover adjustment (v1)**: phrase plans only. The outgoing track
  is the fixed reference; edits snap to outgoing bars, Brain validates/clamps
  and re-arms Engine with an adjusted `MixPlan`. Default fade adjustment is
  Phase 5.5 and is free (no bar snapping).

## 4. Protocol additions

Names are indicative; `crates/protocol` and `blood/brain` share fixtures.
Existing `open_pool`, `add_to_pool` and `set_order_mode` intents are replaced
or retired by the crate/queue model (Smooth flow and baseline ordering stay
internal to the Brain for tests).

### UI → Brain intents

| Method | Params | Notes |
| --- | --- | --- |
| `import_library` | `paths` | Import into the Library only; analysis runs in Engine. |
| `reanalyse_tracks` | `track_ids` | Force fresh analysis of failed/selected tracks. |
| `create_crate` | `name`, `track_ids` (optional) | Empty or from selected tracks. |
| `rename_crate` | `crate_id`, `name` | |
| `delete_crate` | `crate_id` | Confirm in UI; never touches the Queue. |
| `add_to_crate` / `remove_from_crate` | `crate_id`, `track_ids` | Toggle membership; no Queue change. |
| `add_to_queue` | `track_id` | Analysed only; insert below latest Pin, unpinned, duplicate refused. |
| `queue_crate` | `crate_id` | Append analysed crate tracks below latest Pin, skipping unanalysed/duplicates. |
| `move_queue_entry` / `remove_queue_entry` | positions | Row move pins the moved row; Preload lock enforced. |
| `order_queue` | — | Energy-aware order (rows after latest Pin); marks Queue ordered. |
| `start` | — | Requires ordered Queue and ≥2 analysed tracks (Brain rejects `not_ordered` / `not_enough_tracks`; UI orchestrates seeding/ordering/dialog). |
| `pause`, `resume`, `next`, `stop` | — | Unchanged semantics. |
| `set_planned_length` | `planned_length_seconds` | Editable before/during Session; marks Queue unordered when stopped. |
| `set_queue_end_behavior` | `repeat` / `stop` | Persisted by Brain. |
| `set_master_gain` | `gain` | Forwards to Engine `[Master] gain`. |
| `set_transition_override` | `mix_point`, `mix_end`, `in_point` | Manual crossover for the armed phrase plan; Brain clamps and bar-snaps, then re-arms Engine. Default fade override is Phase 5.5. |
| `reset_transition_override` | — | Clear the override and restore the automatic plan. |
| `get_track_waveform` | `track_id` | Returns downsampled waveform summary (cached by UI). |
| `get_track_art` | `track_id` | Returns cover image bytes (cached by UI). |

### Brain → UI events

- `session_snapshot`: as today plus `queue_ordered`, `queue_end_behavior`,
  `master_gain`, Session `pool`, and transition status with incoming
  `in_point` / incoming overlap end and a manual-override (`custom`) flag.
  `track_features` include title/artist and `engine_version` carries the
  Engine handshake version for the Settings dialog.
- `library_snapshot`: `LibraryTrack` records (track id, title, artist, album,
  duration, bpm, key, energy rating, analysis status) and `Crate` summaries
  (id, name, track ids); sent at startup and after imports, analysis changes,
  re-analysis and crate edits.
- `session_live` (~10 Hz while playing): playback position, Queue runout
  seconds, planned-set remaining seconds when a planned set length is set, and
  master L/R levels.
- `get_track_waveform` / `get_track_art` responses with compact payloads.

### Brain ↔ Engine

- Requests: `library_list` (tracks + status + crates), crate
  create/rename/delete/add/remove using openDJ's crate API, `analyse` (returns
  stored features without decoding when present) and `reanalyse`,
  `track_waveform`, `track_art`, `set_master_gain`, plus existing import,
  track features, mix plan, play/preload/arm/pause/resume/next/stop requests.
  `arm` accepts an explicit `MixPlan` so Brain can re-arm a manual override;
  Phase 5.5 extends it to an explicit manual Default fade window and cue.
- Engine events: existing analysis progress/finished/failed, playback/position
  state, transition progress/finished, track finished, audio errors; add
  `master_levels` (L/R, ~20 Hz) and incoming mix-window fields in arm/transition
  responses.
- Engine internal: Keylock on both decks; Tempo reset (`rate_reset`) after
  transitions and rate 0% on load; stored-feature reuse; persisted waveform
  summary and cover extraction.

### Storage

- `library.sqlite` in the user config (`%APPDATA%\autodj` on Windows,
  `AUTODJ_LIBRARY_PATH` override) already holds openDJ's Library tables and
  `autodj_track_features`. Extend the sidecar's feature store with title/album
  as needed, a compact downsampled 3-band waveform summary per track, and cover
  art (cached files or DB, served on demand). Crates use openDJ's existing
  `playlists`/`playlist_tracks` crate rows. No new database.
- openDJ's engine analysis cache continues to hold the full analysis; the
  sidecar's stored feature record lets restart skip re-analysis.
- The Brain persists only the Queue-end behaviour setting in a small settings
  file under the app config; no Session file exists. Manual transition
  overrides are Session state only and are not persisted.

## 5. Verification

- Protocol fixtures for every new request/event/type, checked by Rust and Blood
  mirrors.
- Engine tests: stored-feature reuse (no re-analysis), Library/crate CRUD and
  persistence, waveform summary and cover retrieval, master gain/levels,
  Keylock + Tempo reset controls, arm accepting an explicit `MixPlan` override
  and validating/falling back on bad bounds.
- Brain tests: insertion below latest Pin, Pin/reorder suffix rules, opener pin,
  ordered/unordered invalidation, Play gating and seeding, crates decoupled from
  Queue, Queue-end Repeat/Stop, runout estimate, manual phrase-plan override
  (bar snapping, clamps/minimum overlap/playback-position guard, re-arm, custom
  snapshot flag, Reset/clear rules, logs).
- Rune headless snapshots from fixture snapshots/library/live events for all
  listed UI states, including a custom override state; the drag/reorder,
  crossover drag input and full-width waveform rendering spike is complete
  (findings, timings and workarounds in `docs/phase-4-spike.md`).
- Default fade manual adjustment tests (free movement, explicit fade window in
  Engine) land with Phase 5.5.
