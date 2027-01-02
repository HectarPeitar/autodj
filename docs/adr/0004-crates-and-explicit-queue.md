# Crates persist in the Library; the Queue is explicit

Named Crates (flat, unordered, unique sets of tracks) live in the Engine's
persistent Library using openDJ's crate storage. Imports add tracks to the
Library only. The operator builds a Session's Queue explicitly from Library
tracks and Crates; the Brain no longer auto-pools imports and a Session never
pulls an unqueued track from a Crate automatically. An empty Queue is seeded
from the open Crate only when the operator presses Play, and when the Queue
drains the Session either stops or replays tracks already played (Repeat
default) — never unplayed Crate tracks. Once playback starts, Crates are fully
decoupled: editing a Crate never changes the running Queue.

Ordering (Energy aware) is a stopped-state action (`Order queue`, or automatic
with the ordering dialog when Play is pressed unordered). Before Play only a
track dragged to position 0 is pinned; while playing, moving a row pins it.
Rows up to and including the latest Pin keep their slots under ordering and
only rows after the latest Pin are reordered. Manual moves can cross or
overwrite Pins, with existing Pins shifting with their rows. Queue additions
insert directly below the latest Pin. During playback, queue edits reorder
that suffix immediately.

**Considered Options**
- Auto-adding every analysed import to a Session Pool (the earlier Phase 2–3
  behaviour)
- One active persistent Pool crate per Session whose edits continuously re-plan
  the Queue
- A fresh Pass over the whole Pool crate when the Queue runs out
- Auto-pooling from Crates on playback events

**Consequences**
- Engine owns persistent Crate storage and Library/crate queries; Brain owns
  the Queue, Pins, ordered state, Session tracks (Pool) and the Queue-end
  setting. openDJ's crate API is reused instead of a new store.
- Play needs explicit ordered state; ordering dialog and runout timer become
  part of the UI contract.
- Existing `open_pool`/`add_to_pool` intents and the auto-pooling paths in the
  Brain are replaced; golden tests for queue construction must be updated to
  the new Pin rules.
