# autodj plan

## Goal

Build a separate party auto-DJ that can run a dance party without a DJ, and use it as the field test for openDJ's beat-grid, phrase, energy, key and Automix algorithms.

The app is its own product and can change freely. The durable outputs are the tested behaviour, fixtures and requirements that can later be implemented in openDJ. This is not a fork of openDJ; it reuses openDJ's Rust engine as a sidecar.

## Decisions

- **Target: native Windows.** The party build runs on Windows with one stereo main output (no headphone pre-listen, no internet needed), built and tested natively there; WSL is for development and Linux-side checks. Blood's Windows build needs Clang + MSVC Build Tools.
- **UI: Rune**, in Rust. The UI displays state and sends user intents. It contains no queue, policy or audio logic.
- **Brain: Blood.** Queue, Pins, ordering, next-track choice, energy/key rules, transition policy, queue-end behaviour, session state and logs live here. Crates are Library data, not Brain state.
- **Engine: Rust sidecar** wrapping `opendj-engine`, `opendj-library` and the pure `opendj-app-core` mix-plan code for import, analysis, playback, decks and mixer. It owns the dedicated Library database, including its Crates and stored analysis, and exposes openDJ's phrase-aware mix plan as a query. All real-time audio stays in this process.
- **Transport: JSON lines over stdio.** UI spawns Brain; Brain spawns Engine. Each link starts with a version handshake; commands carry request ids; processes push events. There is no session file, reattach or live crash recovery: if any process or link fails, the music stops with a quick fade and the app is relaunched from scratch.
- **Crates are persistent; the Queue is explicit.** Named, unordered Crates live in the Engine's Library (openDJ's crate storage) so music can be organised ahead of time. Imports add only to the Library. The operator builds the Session's Queue explicitly from Library tracks and Crates; a Session never pulls an unqueued track from a Crate automatically. The settled Phase 4 shape is in `docs/phase-4-ui.md`.
- **The armed transition is adjustable by hand.** While a transition is armed, the outgoing track is the fixed, running reference and the operator can adjust the crossover around it: move or resize the transition window and slide the incoming track relative to outgoing. For phrase plans the Brain owns the override, snaps edits to outgoing bars, re-arms the Engine and logs it; Reset restores the automatic plan. Manual Default fade adjustment (free, without bar snapping) is deferred to Phase 5.5, after v1.
- **Licence: GPL-2.0-or-later**, matching openDJ. Upstream Rune and Blood toolchains are MIT and keep their own licences and notices.
- The repository is public.

## Shape

```text
Rune UI (Rust)
  render snapshots, send operator intents
        │ JSON lines over stdio (UI spawns Brain)
        ▼
Blood brain
  queue, pins, ordering, next-track pick, energy/key policy, transition rules, logs
        │ JSON lines over stdio (Brain spawns Engine)
        ▼
Rust engine sidecar
  openDJ library, crates and analysis + playback + suggested phrase mix plan
```

The three processes are separate because the UI and Engine are Rust while the Brain is Blood. Any closed link ends the Session: the Engine fades quickly, logs why and exits.

## Architecture

### Processes and state

Three small executables ship side by side in one app folder: the Rune UI, the Blood Brain and the Rust Engine. The operator launches the UI; the UI spawns the Brain and the Brain spawns the Engine, each over a pair of stdio pipes carrying JSON lines (one JSON object per line; stdout carries protocol only, logs go to stderr and files). Children are found next to their parent's executable.

There is exactly one owner for each piece of state:

| State | Owner | Reaches others as |
| --- | --- | --- |
| Library, Crates, analysis, waveforms/covers, master gain/meters, decks/mixer, audio output, execution of an armed plan | Engine | protocol queries and events |
| Queue, Pins, ordering state, Pool (Session tracks), Preload lock, planned length, queue-end behaviour, Energy arc, transition policy and manual transition override, Session logs | Brain | Session snapshots, Library snapshots and live telemetry to UI; commands to Engine |
| Snapshot rendering, ordering dialog and operator input | UI | intents to Brain |

No shared memory, files or database sit between processes; only the Engine opens the Library database. Tracks are referenced everywhere by Engine Library track id; file paths appear only in import requests and their per-`path` error reports.

Library tracks, stored analyses and Crates persist across launches. Session state (Queue, Pins, current/next tracks) does not: there is still no session file. Only the Queue-end behaviour setting persists, written by the Brain.

### Lifecycle

- **Start:** UI starts Brain, Brain starts Engine; each link completes its version handshake before the first command; Brain sends the first full snapshot to the UI.
- **Normal end:** Stop (after confirmation) or planned end fades out through the Engine and resets the Session to stopped (current/next cleared, Preload lock released); Brain, Engine and UI stay alive with the window open ready for another Queue and Start. Window close ends the app: closing while music plays asks "Stop music and close?" first, then the links close and all three processes exit.
- **Link failure:** EOF or a failed write on any link ends the Session. The Engine fades quickly and exits; Brain and UI exit. Nothing reconnects, recovers or keeps playing orphaned.
- **Protocol error:** a malformed or unexpected message is fatal on that link: log the offending line and exit.

### Wire protocol

Both links use the same JSON-lines envelope:

- Handshake message first in each direction carries the protocol version (and sender name/version); a mismatch stops with a clear error.
- Requests carry an `id` and receive one response with the same `id` — either `ok` plus a payload, or an `error` with `code` and `message`. Events carry no `id` and may arrive at any time.
- Field names are stable; Rust types live in `crates/protocol` and their Blood mirrors in `blood/brain`. Shared sample messages in `fixtures/protocol/` are checked by both sides against the same fixtures.

Message roles:

- **UI → Brain:** operator intents — import paths into the Library, re-analyse failed tracks; create/rename/delete Crates and add/remove their tracks; add a track or a Crate to the Queue, move/remove a Queue entry, order the Queue, Start, Pause/Resume, Next, Stop, set planned length, set Queue-end behaviour, set master gain; adjust or reset the armed phrase-plan crossover by hand (Default fade override is Phase 5.5); lazy reads of track waveform and cover art.
- **Brain → UI:** full Session snapshot after state changes — Queue, Pins, ordered state, Session tracks and features, now/next, Preload lock, transition status including the incoming track's mix window and a manual-override flag, planned length, Queue-end behaviour, master gain, warnings and errors; a separate Library snapshot (Library tracks with analysis status, Crates and membership) on startup and after Library/Crate changes; and a small `session_live` event at ~10 Hz while playing (playback position, Queue runout estimate, master L/R levels). The UI replaces its view with the newest snapshot and keeps no policy state.
- **Brain → Engine:** requests — import paths, analyse tracks (reusing stored features), query Library tracks and Crates, create/rename/delete Crates and edit crate membership, query track features/waveform/cover, query mix plan for a pair, preload and arm the next transition (plan, an explicit manual-override plan, or Default fade), Pause/Resume, Next, Stop, set master gain.
- **Engine → Brain:** asynchronous events — analysis progress and finished/failed with feature record, playback/position state, master L/R levels, transition progress/finished, track finished, audio errors.

### Engine sidecar

openDJ's `AudioEngine` keeps all real-time audio on its own threads, driven through `ControlRegistry` controls (decks, mixer, crossfader, play position). The sidecar's loop only drives controls and observes positions; it does no audio work itself.

- **Control loop (single owner):** one thread owns the Library handle, the armed transition state and the protocol writer; a stdin reader thread feeds it a channel, and it waits on that channel with a ~10 ms timeout so commands are handled promptly and the transition deadline keeps moving. It never decodes or analyses tracks.
- **Analysis workers:** import path resolution runs on its own `import-resolver` thread while a single `analysis-worker` thread runs all decoding and analysis through `opendj-engine` and `opendj-library` (`loader`, `analysis`, `phrases`), posting progress and results to the control loop, which writes the Library database and emits feature records. The analysis worker prioritises each new request (newly imported or re-analysed tracks) ahead of older queued backlog, so it waits at most for the analysis already in flight; order within one request is preserved and bulk analysis stays single-worker. Stored feature records are reused instead of re-analysing a track on later launches. One analysis worker keeps CPU use from starving audio.
- **Library and Crates:** uses openDJ's Library tables and its crate API (`PlaylistKind::Crate`) for persistent, unordered, unique Crates; serves the Library track list with analysis status, stored feature records (including title/artist), downsampled 3-band waveform summaries and cover art (decoded through openDJ's cover lookup) on demand.
- **Transition driver:** keeps the preloaded next track and armed plan (or Default fade). On each tick it compares the outgoing playback position to the Mix point; there it drives the controls to start the mix, reports progress and emits completion. Beat-matching is openDJ's one-shot `beatsync` within ±8%; **Keylock** is on for both decks. After a transition finishes, the incoming deck's tempo creeps back to its own BPM at 0.5%/s through openDJ's `rate_reset` (cleared before the next mix), and every track load resets that deck's rate to 0%. Next asks for a fresh transition at the closest usable phrase boundary (else Default fade); Pause/Stop drive fades through the controls. Arm accepts a caller-supplied `MixPlan`, so the Brain can re-arm a manually adjusted crossover; unusable or out-of-range plans fall back to the Default fade.
- **Master controls:** exposes `[Master] gain` and the stereo `VuMeterL/R` levels to the Brain.
- **Mix-plan adapter:** wraps `opendj-app-core` `automix_phrases` (`of`, `in_point`, `plan`) as a pure query for a pair of tracks.
- **Dependencies:** `opendj-engine`, `opendj-library` and `opendj-app-core`, with `default-features = false` (no lyrics, Link or DVS). Windows builds inherit openDJ's cpal ASIO feature, so the Windows build machine needs LLVM/libclang like openDJ's Windows build.

### Brain

A single event loop owns Session state; nothing else touches it. Blood tasks read the UI link and the Engine link into channels, and a timer supplies ticks; the loop consumes one event at a time and returns effects (commands, snapshot, log records).

- **Pure policy core:** session state machine (Queue, Pins, ordered state, Pool of Session tracks, Preload lock, Queue-end behaviour, manual transition override), Energy aware ordering with the fixed energy rating, Energy arc and artist rule, next-track choice, transition policy and fallback; Smooth flow and the openDJ baseline orders remain fixture-tested functions. Ordering reorders only rows after the latest Pin and uses a top-pinned opener as the starting point. Functions take features, state, time and random seed, and return decisions and effects — no I/O, so they are tested directly against golden fixtures.
- **Adapters:** UI and Engine protocol codecs, Library/Crate bridge and cache, feature cache filled from Engine events, snapshot/live emitter and JSONL log writer.
- **Invariant:** Brain schedules and produces explanation text; it never decodes audio, touches the Library database or runs real-time code.

### UI

The Rune app renders the latest Session and Library snapshots, shows the openDJ-style playback visuals and translates input into intents. A background reader threads the Brain's stdout into Rune state; intents are written as single lines to Brain's stdin. It contains no Queue, ordering, energy or audio logic and never waits on the Engine. The settled layout, states and dialogs are in `docs/phase-4-ui.md`.

### Session flow

1. Launch: Engine opens the Library; Brain requests the Library snapshot (tracks, analysis status, Crates) and sends it with the initial Session snapshot. The Queue is empty. Importing paths adds tracks to the Library only and analyses them in the background; stored analyses are reused rather than re-run.
2. The operator builds the Queue: `+ Queue` for one track, `Queue crate` or dragging a Crate for its analysed tracks (both insert below the latest Pin and mark the Queue unordered), drag to pin/reorder, remove. Dragging a song to position 0 before Play pins it as the opener and starting point for ordering. `Order queue` orders immediately; otherwise Play shows the ordering dialog, orders, then starts.
3. Play with an empty Queue and a Crate open seeds the Queue from that Crate's analysed tracks first; an empty Queue without an open Crate is refused. Play needs at least two analysed queued tracks, takes the first as current and the second as next, asks Engine for the phrase mix plan, tells Engine to play, then preloads and arms the next track with that plan or the Default fade.
4. Engine starts the transition at the Mix point automatically with one-shot beat-matching and Keylock on; after the mix the incoming Deck's tempo creeps back to its own BPM via `rate_reset`. Brain starts the Preload lock 60 seconds before the Mix point, receives progress/finish events, logs the transition, advances the Queue and preloads the following pair.
5. Queue edits, Next, Pause/Resume, Stop, planned-length changes and Queue-end behaviour changes are intents; Brain applies them, reorders only rows after the latest Pin on queue edits during playback, sends the resulting commands to Engine and publishes fresh snapshots. Crossover overrides are intents too: while the transition is armed (not yet started), Brain validates the adjusted window and incoming cue and re-arms the Engine; Reset restores the automatic plan. Crates are fully decoupled: editing a Crate never changes the running Queue.
6. When the Queue runs out: Repeat (default) starts a fresh Pass over the tracks already played in the Session with Pins cleared; Stop ends the Session. A Planned set length chooses the natural track end closest to the target instead of another fresh Pass, lets that final track play out (no hard cut), and ends the Session when it finishes. Nothing unplayed is ever pulled from a Crate.

## Ownership

### Rune UI

- openDJ-like single window: top bar with settings gear, centered name and visibly disabled Master gain + stereo VU meter placeholders until real Engine data is wired; the waveform area shows two current/next strips with neutral `Waveform pending` placeholders until waveform summaries are wired (planned: full-track overview colours and an aligned crossover preview while a transition is armed and playing, on a shared zoomed timeline with phrase bands, shaded overlap column, mix markers and crossfade opacity, outgoing fixed); deck panels with album art or placeholder, title/artist, full track duration until live playback position exists, native BPM, Camelot key and a pending mini-waveform placeholder (planned: phrase colours and two mix markers); transport row with Pause/Resume, Start Automix/Stop and Next, planned set length and Queue runout timer; bottom Library rail / song list / Queue panel. Details in `docs/phase-4-ui.md`.
- Manual crossover adjustment (phrase plans in v1): drag the overlap block or either edge to move/resize the transition window on the fixed, running outgoing track, and drag the incoming lane to slide the incoming track relative to outgoing (changing its cue point/alignment). Phrase-plan edits snap to outgoing bars. Custom state is shown in the chip and status with a Reset action; times, deck markers and runout update live. Default fade adjustment is Phase 5.5.
- Library: import files/folders (imports add to the Library only, with analysis progress), `All tracks` and a flat list of Crates with create/rename/delete. Multi-select by row highlight (Ctrl/Cmd-click, Shift-click); drag selected rows to a Crate, `Add to crate ▾`, `Add selected to new crate…`, remove from crate. Song list header shows total duration and track count for the active view. Non-analysing rows (unanalysed, analysed, failed) show a Re-analyse action; `+ Queue` is disabled with the reason "Songs need to be analysed before they can be added to the queue".
- Queue: `+ Queue`, drag a Crate or `Queue crate`, drag reorder/pin, remove; locked next track protected by the Preload lock; Order queue button and ordered/unordered state; ordering dialog with indeterminate progress, why-wait message and Cancel when Play is attempted unordered; Queue track count in the panel header and Queue runout timer in the transport row; Queue-end behaviour setting (Repeat by default, Stop) persisted in Settings with log folder, audio status and versions.
- Close confirmation while playing ("Stop music and close?"); link failure shows one error screen.
- Show warnings/errors, fallback reason, transition status, current/next BPM/key/energy, phrase/transition progress and Preload lock state in the main view.
- Never call the audio engine directly; send intents to the Brain and render snapshots.
- Optional later: diagnostic view for comparing tracks and annotations.

### Blood brain

- Own Queue, Pins, ordering state, Pool (Session tracks), Queue-end behaviour and Preload lock. Crates and Library are Engine data, reached only over the protocol.
- Ordering: Energy aware is the only UI Order mode (openDJ's six baselines stay Brain fixtures/tests), using the fixed 1–10 energy rating. Adds land below the latest Pin as unpinned rows; only rows after the latest Pin are reordered; a top-pinned opener seeds the calculation. Queue edits while stopped mark the Queue unordered; while playing they reorder the suffix after the latest Pin immediately.
- Next-track selection, including reactive picks when a track is skipped or the Queue changes, and fallback when optional analysis is missing. Unanalysed/failed tracks never enter the Queue.
- Energy arc: warm-up, build, peak and cool-down across the Session, with smaller waves on long runs; optional planned set length, editable mid-Session; Queue-end behaviour Repeat (default: fresh Pass over tracks already played, Pins cleared) or Stop.
- Artist rule: never schedule the same artist back-to-back while another artist is available in the Pool; treat recent repeats as a soft penalty; repeat only when the Pool leaves no choice.
- No automatic crate pulling: only explicit `+ Queue`, `Queue crate`/crate drag and the empty-Queue + open-Crate Play seed add tracks to the Queue. Crates never change a running Session.
- Transition policy: choose the mix plan or fallback for the chosen next track, arm it with the Engine, and write status text and warnings. Use openDJ's phrase-aware plan when available and the Default fade otherwise. Keep transition planning separate from ordering.
- Manual transition override: while the next track is preloaded and the transition has not started, accept an operator override of the armed phrase plan. Keep the outgoing track as the fixed reference; validate and clamp the adjusted mix window and incoming cue, snap phrase-plan edits to outgoing bars, re-arm the Engine with the adjusted `MixPlan`, mark the snapshot as custom, log the override, and clear it on Reset, Next, re-plan or a new pair. Refuse moves behind the current playback position or after the transition starts. Default fade override is Phase 5.5.
- Session state, Queue runout estimate, persisted Queue-end behaviour setting and structured logs; never open the Library database or touch audio.

### Rust engine sidecar

- Own the dedicated Library database: only the Engine opens it, and it is never the DJ's live openDJ library during experiments. Library tracks, analyses, features and Crates persist across launches in it.
- Import folders, playlists and files into the Library only; run analysis and report BPM, key, energy rating and curve, beat grid, phrases, duration, sound start/end, markers and available mix points, with analysis progress. Reuse stored feature records instead of re-analysing an already-analysed track.
- Crates: list, create, rename, delete and add/remove tracks using openDJ's crate API (`PlaylistKind::Crate`; unordered, each track once, a track may be in many Crates).
- Serve the Library track list with analysis status, TrackFeatures (including title/artist), downsampled 3-band waveform summaries and cover art on demand; expose `[Master] gain` and stereo `VuMeterL/R` levels.
- Play, pause/resume, seek, Next, preload the next track, and execute an armed transition plan with beat-matching and crossfades on openDJ's decks and mixer, using the Windows default output device. Use one-shot `beatsync` within ±8%, Keylock on for both decks, reset rate to 0% on every load, and apply `rate_reset` (0.5%/s) to the incoming deck after the transition finishes. Arm accepts a caller-supplied `MixPlan` override and validates it.
- Start an armed plan automatically at its mix point and report progress; pause/resume with a slight fade; stop with a fade.
- Expose openDJ's phrase-aware Automix plan for a pair of tracks.
- Emit events: track finished, transition progress, playback/position state, master levels, audio errors, analysis progress.
- Provide a terminal driver for testing without Rune or Blood.
- If its link to the Brain closes, fade quickly, log the reason and exit.

## Taking from openDJ

| What | openDJ source | Use in autodj |
| --- | --- | --- |
| Energy analysis | `crates/engine/src/energy.rs` | Engine sidecar; exposed to the brain |
| Key detection and Camelot mixing | `crates/engine/src/key.rs` | Engine sidecar; compatibility rules in the brain |
| Crates (persistent, unordered sets) | `crates/library/src/sets.rs`, `Library::{create_crate, add_to_playlist, playlists, playlist_tracks}` | Engine Library storage behind the Crate feature |
| Keylock and rate reset | `crates/engine/src/engine.rs` (`keylock`, `rate_reset`), `engine/deck.rs` (`reset_rate`, 0.5%/s) | Keylock on both decks; Tempo reset after a Transition |
| Queue orders: Shuffle, BPM low to high, BPM high to low, Harmonic path, Smooth flow, Reverse | `crates/engine/src/mix_order.rs` | Baseline ordering in the brain |
| Dynamic next-track picker | `crates/app/src/keep_going.rs` | Baseline for skip/queue exhaustion |
| Phrase-aware Automix plan | `crates/app-core/src/automix_phrases.rs` | Engine query for v1; transition policy is the brain's |
| Beat grid and phrase detection | `crates/engine/src/beats.rs`, `phrases.rs`, `gridfit.rs` | Engine sidecar, not rewritten in Blood |

Do not rewrite beat/phrase detection or audio decoding in Blood for this prototype: the party should exercise openDJ's existing algorithms. The new experiment is the policy layer above them.

Keep Rust fixtures of openDJ's ordering and transition plans as an oracle. When the brain implements an order, compare its output with the fixture before trusting it. Those fixtures also become the Rust tests for the later port.

### Test audio and fixtures

- Local raveform test tracks live outside the repo and are read-only; audio files, zips, `raveform/` and `local-tracks/` are gitignored. Never commit audio or raveform metadata (`tracks.jsonl`, `mixes.jsonl`, genres).
- Committed golden fixtures reference tracks by content hash or stable track id only, never by filename, title, video id or path.
- Deterministic fixtures (synthetic features like openDJ's `fixtures.rs`, plus recorded order/plan JSON) keep CI runnable without the audio.

## Ordering and transitions

Treat these as separate problems:

1. **Ordering** decides which tracks come next.
2. **Transition planning** decides where and how the next track is mixed in.

Ordering:

- openDJ's six orders stay in the Brain as baseline tests; the UI exposes only **Energy aware** (no mode selector).
- **Energy aware** is the default order mode: it shapes the Queue along the Energy arc using the fixed 1–10 energy rating, avoids large energy jumps unless requested, balances energy direction with key steps and tempo jumps, keeps artist variety, and explains every choice in the log. Harmonic mixing uses the Camelot rule: same key, ±1 on the same ring, or the same number on the other ring.
- The operator builds the Queue explicitly. `+ Queue`, `Queue crate` and crate drags insert below the latest Pin (at the end with no Pins) as unpinned rows; duplicates are refused and unanalysed/failed tracks are skipped. Before Play only a song dragged to position 0 is pinned (the opener and starting point of the calculation); while playing, dragging a row pins it at its new position. Rows up to and including the latest Pin keep their slots; only rows after the latest Pin are reordered.
- Stopped-state edits (adds, removes, moves, crate fills, planned-length changes) mark the Queue unordered; `Order queue` orders it immediately, and Play while unordered shows the ordering dialog, orders, then starts. While playing, queue edits reorder the suffix after the latest Pin immediately. Crates never change a running Queue.
- Long runs rise and fall in waves rather than following one monotone ramp.

Transitions:

- Preload the next track onto the idle deck as soon as it is chosen and arm its plan.
- The Preload lock starts 60 seconds before the mix point and lasts until the transition starts; only the preloaded next track and its plan are locked (the rest of the Queue stays editable); a manual crossover override is an explicit operator action on the locked pair and replaces the armed plan until the transition starts. If the mix point is already inside that window when a track is preloaded, it locks immediately.
- The Brain chooses the plan or fallback for the pair and arms it; the Engine starts the mix at the mix point automatically and reports progress. The Brain can cancel/replace it or trigger Next.
- Manual crossover adjustment (v1, phrase plans): before the transition starts, the operator can adjust the armed plan around the fixed, running outgoing track. Dragging the overlap block moves the transition window, dragging either edge changes its length, and dragging the incoming lane slides the incoming track relative to outgoing (changing the incoming cue point and alignment). Phrase-plan edits snap to outgoing bars; clamps keep points inside both tracks, keep a minimum overlap and never move the mix point behind current playback. Brain owns the override, re-arms Engine with the adjusted `MixPlan`, logs it, and clears it on Reset, Next, re-plan or a new pair; Reset restores the automatic phrase plan. Default fade manual adjustment is Phase 5.5.
- Beatmatching is one-shot `beatsync` within ±8% at the mix point, with **Keylock** on for both decks. After the transition finishes, the incoming deck's tempo creeps back to its own BPM at 0.5%/s through `rate_reset`; `rate_reset` is cleared before the next beat-match and every track load resets the deck's rate to 0%.
- Next triggers a fresh transition at the nearest usable phrase boundary at or after the current playback position, with a mix length that fits before the track ends, falling back to the Default fade if no boundary fits.
- Tracks missing optional analysis still play with the Default fade and a warning; unanalysed or failed tracks never enter the Queue and are skipped with a visible status/count when a Crate is queued. In v1 the Default fade is not manually adjustable; free, non-snapping adjustment lands in Phase 5.5.
- Pause/resume uses a slight fade; Stop fades out and ends the Session.

Every transition log records the outgoing and incoming track, the chosen points, phrase kinds, energy/key/BPM, rule or fallback used, actual mix length, whether the DJ skipped it, any manual override (automatic plan, adjusted points, reset) and any audio error.

## Reliability for parties

- Audio runs only in the engine process and uses openDJ's decks, mixer and output path (Windows default output device).
- Preload the next track well before the transition and keep a safe default fade when analysis is missing.
- There is no live crash recovery: if any process or link fails, the music stops with a quick fade; relaunch and start fresh. Keep a plain fallback playlist for manual use while restarting.
- Test several hours before the first party, including missing analysis, short tracks, tempo jumps, removed upcoming tracks and closing the UI or Brain.
- Build and test the Windows binaries natively on Windows; freeze the tested binary and dependencies before the event.
- Keep a terminal driver. Log everything under the ignored `logs/<session-id>/` (`brain.jsonl` for intents, ordering and transition decisions, warnings; `engine.jsonl` for commands, playback/transition events and errors), collect the logs after the party and turn failures into tests and fixtures.

## Rune and Blood experiments

Rune and Blood are both pre-release. Pin Rune to a revision and Blood to a compiler version (Blood 0.0.27), and record the versions in the repo (`Cargo.lock` and `compat/UPSTREAM.md`).

Both projects currently say they do not take outside pull requests. Contribution is mainly minimal issues and reproducers:

- keep a tiny standalone repro for every upstream problem, not a link to the whole app;
- file issues with platform, pinned version, expected/actual and logs;
- track each issue and workaround in `compat/UPSTREAM.md`;
- carry a local patch only if it blocks the party and link it from the issue;
- never block progress on an upstream fix before a party.

openDJ dependency: use the local path during development, and a pinned public git rev for public/party builds — upstream `openwave-studio/opendj` unless an actual blocker needs a patch on the fork (`HectarPeitar/opendj`), recorded in `compat/UPSTREAM.md`.

Blood stays out of the real-time audio path. It is the brain for decisions; the engine executes them.

## Repository layout

```text
autodj/
├─ Cargo.toml                Rust workspace
├─ PLAN.md
├─ GLOSSARY.md
├─ README.md
├─ LICENSE
├─ AGENTS.md
├─ docs/
│  ├─ adr/                   architecture decisions
│  ├─ phase-4-ui.md          settled Phase 4 UI and protocol design
│  ├─ phase-4-spike.md       throwaway Rune capability-spike findings
│  └─ agents/                agent skill configuration
├─ compat/UPSTREAM.md        pinned versions, issues, workarounds
├─ fixtures/                 golden ordering/plan fixtures and protocol samples
├─ crates/
│  ├─ protocol/              shared wire message types and protocol version
│  ├─ engine-sidecar/        openDJ wrapper + library/analysis/playback/plan stdio service
│  ├─ ui-rune/               Rune UI
│  ├─ ui-spike/              throwaway Rune capability spike (#36)
│  └─ terminal-driver/       terminal protocol clients (Engine and Brain+Engine, no Rune)
├─ blood/
│  └─ brain/                 Blood queue/ordering/state machine
└─ logs/                     ignored session logs
```

## Build order

### Phase 0: bootstrap

- [x] Create the Rust workspace with `crates/protocol`, `crates/engine-sidecar`, `crates/ui-rune` and `crates/terminal-driver`; pin Rune to a `dev` revision and Blood to 0.0.27; record in `compat/UPSTREAM.md`.
- [x] Add `compat/UPSTREAM.md`.
- [x] Set up the openDJ dependency: local path during development, pinned public git rev for builds.

### Phase 1: engine sidecar

- [x] Import a folder, playlist or files into a dedicated database.
- [x] Analyse tracks and emit feature records plus analysis progress (BPM, key, energy, grid, phrases, times).
- [x] Headless play/pause/resume/seek/next, preload the next track, and stop with a fade using the Windows default output device.
- [x] Expose the openDJ phrase-aware mix plan for a pair.
- [x] Versioned JSON-lines protocol in `crates/protocol` (handshake, request ids, events); sample messages in `fixtures/protocol/`.
- [x] Terminal Engine protocol client in `crates/terminal-driver`.
- [x] Record golden fixtures from openDJ ordering/plans (track by content hash only; no paths, filenames or titles).

### Phase 2: Blood brain

- [x] Shared UI↔Brain wire contract and Blood protocol mirror checked against the shared fixtures.
- [x] Three-process lifecycle without Rune: terminal Brain client, Brain spawning the sibling Engine, version handshakes, initial Session snapshot, fatal link errors and link-loss shutdown.
- [x] Terminal Brain protocol client in `crates/terminal-driver` for brain + engine without Rune.
- [x] Pool import and analysis progress: forward open_pool imports to Engine, request analysis, fill the feature cache, join analysed tracks to the Pool, exclude failed tracks with warnings, and surface per-path and request errors in snapshots.
- [x] Maintain Queue and Pins.
- [x] Maintain Preload lock and Session playback/transition state.
- [x] Implement Smooth flow ordering and compare against the Smooth flow fixture cases.
- [x] Next-track picker and default-fade fallback when tracks lack analysis.
- [x] Arm the first transition plan with the Engine; handle pause/resume and Stop.
- [x] Handle Next, queue edits and warnings.
- [x] Gate Start on two analyzed tracks.
- [x] Loop the Pool or stop at the planned end.
- [x] Log decisions and transitions.

### Phase 3: energy-aware ordering experiment

- [x] Add the Energy aware order mode (default) with the fixed energy rating and set-shaping rules.
- [x] Test warm-up → peak → cool-down, long-run waves and smooth-energy cases.
- [x] Implement the artist rule and Pins across re-planning.
- [x] Compare against the openDJ baseline; keep golden cases for anything that wins.
- [x] Keep ordering and transition planning independently testable.

### Phase 4: Rune UI

Settled design: `docs/phase-4-ui.md`, ADR-0004.

Implementation status: Library and Crates landed in #26–#29. The Order/Start slice
landed in #48–#53 — Queue ordered state (`queue_ordered`), `Order queue`, Start
gating and ordering dialog, empty-Crate seeding, playing suffix reorder,
transport controls/planned length, Stop/close confirmations and Preload-lock
refusal — with protocol fixtures, Brain tests and headless Rune tests; the
terminal driver gained `order_queue` and orders the Queue before `start`. The
remaining Phase 4 items below (Queue runout estimate, Queue-end setting, live
telemetry, waveforms/art/master levels, manual crossover override) are still
open. Phase 4.1 boxes stay unticked until the real windowed run with an audio
device verifies them.

- [x] Rune shell connects to Brain and renders Session state.
- [x] Persistent Library import, status and re-analysis.
- [x] Persistent Crates managed from the Library.
- [ ] Protocol/types: title/artist in features; Library snapshot (tracks + crates); crate CRUD; queue ordered state and ordering intents; Queue-end behaviour; `session_live`; master gain/levels; track waveform/art reads; incoming mix window and manual-override flag in transition status; manual transition override/reset intents; sample fixtures on both links.
- [ ] Engine: persistent Library/Crate queries and edits via openDJ crates; skip re-analysis when stored features exist; persist title, downsampled 3-band waveform summary and cover art; serve visuals; master gain and stereo VU events; Keylock on, Tempo reset after transitions, rate reset on load; accept a caller-supplied `MixPlan` override on arm.
- [ ] Brain: explicit Queue model (Pool as Session tracks, Pins with top-opener pin and latest-pin reorder rule, ordered/unordered state), Crate bridge and persistence, ordering on request and on queue edits, Play gating and empty-Queue + open-Crate seeding, queue runout estimate, Queue-end Repeat/Stop setting, Library and live snapshots; manual phrase-plan crossover override (validation, bar snap, clamps, re-arm, custom snapshot state, Reset/clear rules, logs); terminal driver updated.
- [ ] UI shell: Rune connection (spawn Brain, handshake, reader/writer threads, Library/Session/live state), openDJ-like layout (top bar with disabled master placeholder, two current/next overview strips with `Waveform pending` placeholders and an aligned crossover preview once waveform data exists, deck panels, transport, three bottom columns), dark openDJ theme kit.
- [ ] UI interactions: Library import with status and Re-analyse; Crate CRUD, row-highlight multi-select, drag to Crates, add-to-crate menus, add selected to new crate; song list columns/search; Queue add/remove/move/pin/lock, Order queue button, ordering dialog, planned length, runout timer, Queue-end setting; crossover drags (overlap block, edges, incoming lane) with bar snapping, Custom state and Reset.
- [ ] Rendering: aligned crossover preview with crossfade opacity, phrase bands, markers and overlap chip; full-track deck mini waveforms with phrase colours, playhead and mix markers; album art with placeholder; master stereo meter. Until Engine waveform/art/gain/level data is wired, strips and deck waveforms show `Waveform pending` and master controls stay disabled placeholders.
- [ ] Close confirmation, Stop confirmation, warnings/errors/fallback/Preload lock display, link-failure screen; headless Rune fixtures for idle/analysing/ordered/playing/locked/custom/error states.
- [ ] Optional diagnostic view for BPM/key/energy/phrases and transition logs.

Manual Default fade adjustment is deferred to Phase 5.5.

### Phase 4.1: Real-app verification checklist

Run these checks in the windowed Rune UI with the sibling Brain and Engine binaries, a real audio output device, and a small set of local audio files (including a short track, a failed/unreadable import, and a track without phrase analysis). Verify the actual window and audio, not only headless renders. For #48–#53 the implementation, headless tests and a windowed WSLg pass (`OPENDJ_NO_AUDIO=1`, no physical audio device) are complete; audible output and Windows-device checks remain for the party build.

#### Queue, ordering and playback (#28, #29, #30, #31)

- [x] `+ Queue` and double-click add an analysed track below the latest Pin (at the end with no Pins); `Queue crate` and dragging a crate onto the Queue add all its analysed tracks; duplicates are skipped; unanalysed/failed tracks are skipped with a visible count and direct `+ Queue` is disabled with `Songs need to be analysed before they can be added to the queue`; already-queued rows are dimmed; removing queue rows works.
- [x] Drag queue rows to reorder: stopped drags below position 0 reorder without pinning; dragging to position 0 before Play pins the opener and replaces any previous opener Pin; while playing dragging pins the row at its new position and shows the Pin marker; only rows after the latest Pin reorder; removing/shifting pins stays consistent; new additions still land below the latest Pin; dragging shows the row's title — artist preview and a single before/after accent drop line.
- [x] Stopped-state adds/removes/moves/crate fills/planned-length changes mark the Queue unordered; `Order queue` orders the suffix after the latest Pin around the pinned opener with Energy aware (requires at least two analysed tracks) and marks it ordered; the badge reflects ordered/unordered; only Energy aware is offered.
- [x] Start with an ordered Queue starts immediately; Start with an unordered Queue shows the `Ordering the queue…` dialog with why-wait message, indeterminate progress, Cancel and at least ~0.5 s visibility, then starts on completion; Cancel stays stopped; empty Queue + open Crate seeds the Queue and follows the dialog path; empty Queue + `All tracks` is refused with a warning; fewer than two analysed tracks is refused.
- [x] While playing, queue edits immediately reorder only the rows after the latest Pin with no ordering dialog.
- [x] Transport Pause/Resume works; Next starts a fresh transition at the nearest usable phrase boundary; Stop asks `End the session? Music fades out.` and fades out; closing while playing asks `Stop music and close?`; planned set length options (`Off / 30 min / 1 h / 1.5 h / 2 h / Custom…`) work and stop at the planned end.
- [x] Preload lock activates from 60 seconds before the mix point: the locked next row shows its lock and `Next` marker, removal is refused, other rows remain editable, and the status shows the lock; snapshot warnings, fallback reasons and errors are visible.
- [ ] Live telemetry updates at ~10 Hz while playing: current deck remaining time, Queue runout (`Ends in ~… · N tracks`), the planned-set countdown (`Queue ends in H:MM:SS`) beside the transport when a planned set length is set, and Repeat-mode counting for the current pass; changing the MASTER gain control changes audible output and the stereo L/R VU meter responds to real levels.

#### Waveforms, visuals and transitions (#32, #33, #37, #38)

- [ ] Album art (or placeholder), title/artist, full duration (remaining time once live playback position exists), native analysed BPM and Camelot key render on both deck cards; once waveform summaries are wired, mini waveforms show phrase colours and correct mix markers (Mix point/Mix end on current, Mix in/overlap end on next; Default fade window; no markers when no transition is armed); cover art and waveforms survive relaunch and stored-analysis reuse.
- [ ] With no waveform data, the waveform area and deck cards show the neutral `Waveform pending` placeholder (no synthetic bars); once waveform data is wired, two full-track overview strips show 3-band colours, phrase bands, playhead and mix markers, and while armed/playing become one aligned crossover preview with outgoing and incoming aligned at the mix point, phrase bands, shaded overlap column, ghosted pre-load/faded-out regions, crossfade opacity and the overlap chip (`Overlap · N bars · m:ss` or `Default fade · m:ss`).
- [ ] Keylock is on for both decks and tempo changes do not shift pitch; after a transition finishes the incoming deck creeps back to its native BPM at 0.5%/s; the next beat-match starts clean and loading a track resets its rate to 0% so Default fade never inherits a stale rate; deck cards keep showing native BPM.
- [ ] With a phrase plan armed and before it starts, drag the overlap block to move the window, drag either edge grip to resize, and drag the incoming lane to change cue/alignment; edits snap to outgoing bars and update preview, times and deck markers live; edits behind playback or after start are refused; Default fade has no drag handles; when custom the chip shows `Custom`, status shows `manual override`, `Reset` restores the automatic plan, overrides clear on Next/re-plan/new pair, Brain logs automatic and adjusted points, and bad bounds fall back to Default fade.

#### Queue end, settings and smoke flow (#34, #35, #36)

- [ ] Settings gear opens the dialog with Queue-end behaviour (Repeat/Stop), log folder access, audio/engine status and versions; the Library rail shows session warnings/errors count and log folder; the Queue-end setting persists across relaunch.
- [ ] With Stop, the Session ends when the Queue drains; with Repeat (default), it starts a fresh Pass over tracks already played in this Session with Pins cleared, reordered automatically, never pulling unplayed Crate tracks; planned set length lands the final track near the target and lets it finish without a hard cut, regardless of Queue-end behaviour.
- [ ] Three-process smoke flow succeeds without setup: import into Library → create/edit Crates (Queue unchanged) → build Queue → order → start → manually adjust and Reset a phrase-plan crossover → Pause/Resume → Next → Stop → test Repeat and Stop endings.
- [ ] Build and launch the three Windows binaries side by side, repeat the smoke flow on the Windows default audio device, confirm `logs/<session-id>/brain.jsonl` and `engine.jsonl` contain the decisions/events, no orphan processes remain after close or link loss, and headless renders cover idle, analysing, unordered, ordered, ordering dialog, playing with Preload lock, custom crossover override and link-loss error.
- [ ] Drag/reorder and full-width waveform interactions feel responsive at both 1280×800 and 1100×720; record any Rune API gaps or workarounds before the party build.

### Phase 5: party readiness

- [ ] Verify quick-fade stop on link loss and close confirmation.
- [ ] Long-running soak test.
- [ ] Build and freeze Windows binaries/dependencies; test on the party machine.
- [ ] Run at a party and collect logs.
- [ ] Review failures and fix rules.

### Phase 5.5: Manual Default fade adjustment (post-v1)

Deferred from Phase 4; lands after the v1 party build. Default fade adjustments are free (no bar snapping).

- [ ] Protocol/types: extend the manual override intent and transition status to Default fade fallbacks (explicit fade window and incoming cue); sample fixtures on both links.
- [ ] Engine: accept an explicit manual Default fade window and cue for pairs with missing optional analysis instead of always falling back to the fixed Default fade; validate bounds and report fallback when unusable.
- [ ] Brain: allow manual adjustment of an armed fallback transition without snapping; clamp and validate, re-arm Engine, mark custom state, log overrides and apply the same Reset/clear rules.
- [ ] UI: enable overlap/window and edge drags plus incoming-lane alignment on Default fade, with free fine-grained times (no bar snap), an amber `Custom fade` chip/status and Reset.
- [ ] Tests and fixtures, terminal driver coverage, party-build verification.

### Phase 6: back to openDJ

- [ ] Write the requirements and behaviour learned as an openDJ OpenSpec change.
- [ ] Port the winning ordering/selection/transition rules to Rust with the golden fixtures as tests.
- [ ] Keep the Rune/Blood experiments in this repo unless separately adopted.

## Out of scope

- Full DJ controls, FX, stems, recording, controller support, library management and tagging.
- Rewriting decoding, beat detection, phrase detection or audio output in Blood.
- Replacing openDJ's Slint UI with Rune.
- Using Blood in the real-time audio path.
- Writing into a live openDJ library database during experiments.
- Surviving crashes, live UI/Brain reconnect, session handoff or playback without the Brain.
- The remaining five baseline orders (Shuffle, BPM low to high, BPM high to low, Harmonic path, Reverse) and an order-mode selector in the UI; Smooth flow stays a Brain baseline for tests and Energy aware is the only mode offered.
- Crate folders, crate icons/colours, smart crates/playlists and tagging/library-management UI beyond flat Crates and import.
- Automatically pulling tracks from Crates into a Session.
