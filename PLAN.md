# autodj plan

## Goal

Build a separate party auto-DJ that can run a dance party without a DJ, and use it as the field test for openDJ's beat-grid, phrase, energy, key and Automix algorithms.

The app is its own product and can change freely. The durable outputs are the tested behaviour, fixtures and requirements that can later be implemented in openDJ. This is not a fork of openDJ; it reuses openDJ's Rust engine as a sidecar.

## Decisions

- **UI: Rune**, in Rust. The UI displays state and sends user intents. It contains no queue, policy or audio logic.
- **Brain: Blood.** Queue, ordering, next-track choice, energy/key rules, transition policy, session state and logs live here.
- **Engine: Rust sidecar** wrapping `opendj-engine` and `opendj-library` for import, analysis, playback, decks and mixer. It also exposes openDJ's phrase-aware mix plan as a query. All real-time audio stays in this process.
- **Transport: JSON lines over stdio** first. Keep the protocol coarse and versioned. C ABI or a socket can come later if the process boundary becomes a problem.
- **Licence: GPL-2.0-or-later**, matching openDJ. Rune and Blood are MIT.
- The repository is public.

## Shape

```text
Rune UI (Rust)
  render state, send user intents
        │ JSON lines
        ▼
Blood brain
  queue, ordering, next-track pick, energy/key policy, transition rules, logs
        │ JSON lines
        ▼
Rust engine sidecar
  openDJ analysis + playback + suggested phrase mix plan
```

The three processes are independent on purpose. A Rune crash must not stop the music. If Blood disappears, the engine should finish the current track, use its preloaded next track and a default fade, then hold or stop safely.

## Ownership

### Rune UI

- Load or pick a queue, start, pause, skip, remove an upcoming track, stop.
- Show current and next track, BPM, key, energy, phrase/transition status, fallback reason and warnings.
- Choose an order mode.
- Optional later: waveform/phrase view and a diagnostic screen for comparing tracks and annotations.
- Never call the audio engine from a render/event callback; send commands to the brain and render snapshots.

### Blood brain

- Queue and ordering: BPM, key/Camelot, energy, artist diversity and the openDJ order modes as the baseline.
- Next-track selection, including reactive picks when a track is skipped or the queue changes.
- Party energy shaping as the main experiment: warm-up, peak, cool-down, avoiding large jumps and repeated artists.
- Transition policy: when to mix, which plan to use, fallback rules and status text.
- Session state and transition logs.

### Rust engine sidecar

- Import tracks into a dedicated library/database, never the DJ's live openDJ library during experiments.
- Run analysis and report: BPM, key, energy rating and curve, beat grid, phrases, duration, sound start/end, markers and available mix points.
- Play, pause, seek, skip, cue the next track and execute a transition plan with beat-matching and crossfades.
- Expose openDJ's phrase-aware Automix plan for a pair of tracks.
- Emit events: track finished, transition progress, audio errors, analysis progress.
- Provide a terminal driver for testing without Rune or Blood.

## Taking from openDJ

| What | openDJ source | Use in autodj |
| --- | --- | --- |
| Energy analysis | `crates/engine/src/energy.rs` | Engine sidecar; exposed to the brain |
| Key detection and Camelot mixing | `crates/engine/src/key.rs` | Engine sidecar; compatibility rules in the brain |
| Queue orders: Shuffle, BPM, Harmonic, Flow | `crates/engine/src/mix_order.rs` | Baseline ordering in the brain |
| Dynamic next-track picker | `crates/app/src/keep_going.rs` | Baseline for skip/queue exhaustion |
| Phrase-aware Automix plan | `crates/app-core/src/automix_phrases.rs` | Engine query for v1; transition policy is the brain's |
| Beat grid and phrase detection | `crates/engine/src/beats.rs`, `phrases.rs`, `gridfit.rs` | Engine sidecar, not rewritten in Blood |

Do not rewrite beat/phrase detection or audio decoding in Blood for this prototype: the party should exercise openDJ's existing algorithms. The new experiment is the policy layer above them.

Keep Rust fixtures of openDJ's ordering and transition plans as an oracle. When the brain implements an order, compare its output with the fixture before trusting it. Those fixtures also become the Rust tests for the later port.

## Ordering and transitions

Treat these as separate problems:

1. **Ordering** decides which tracks come next.
2. **Transition planning** decides where and how the next track is mixed in.

Start with openDJ's current orders as the baseline. Then add energy:

- shape a set from warm-up to peak to cool-down;
- avoid large upward/downward energy jumps unless requested;
- balance energy direction with key steps and tempo jumps;
- keep artist variety;
- make every choice explainable in the log.

Every transition log records the outgoing and incoming track, the chosen points, phrase kinds, energy/key/BPM, rule or fallback used, actual mix length, whether the DJ skipped it and any audio error.

## Reliability for parties

- Audio runs only in the engine process and uses openDJ's decks, mixer and output path.
- Pre-cue the next track well before the transition.
- Keep a safe default transition if the brain is late, missing or wrong.
- Test several hours before the first party, including missing analysis, short tracks, tempo jumps, removed upcoming tracks and a dead UI/brain.
- Freeze a tested binary and dependencies before the event.
- Keep a terminal driver and a plain fallback playlist.
- Log everything; collect the logs after the party and turn failures into tests/fixtures.

## Rune and Blood experiments

Rune and Blood are both pre-release. Pin Rune to a revision and Blood to a compiler version. Record the versions in the repo.

Both projects currently say they do not take outside pull requests. Contribution is mainly minimal issues and reproducers:

- keep a tiny standalone repro for every upstream problem, not a link to the whole app;
- file issues with platform, pinned version, expected/actual and logs;
- track each issue and workaround in `compat/UPSTREAM.md`;
- carry a local patch only if it blocks the party and link it from the issue;
- never block progress on an upstream fix before a party.

Blood stays out of the real-time audio path. It is the brain for decisions; the engine executes them.

## Repository layout

```text
autodj/
├─ PLAN.md
├─ README.md
├─ LICENSE
├─ compat/UPSTREAM.md        pinned versions, issues, workarounds
├─ fixtures/                 golden ordering/plan inputs and outputs
├─ crates/
│  ├─ engine-sidecar/        Rust wrapper around openDJ engine/library
│  └─ ui-rune/               Rune UI
├─ blood/
│  └─ brain/                 Blood queue/ordering/state machine
└─ logs/                     ignored session logs
```

## Build order

### Phase 0: bootstrap

- [ ] Create the Rust workspace and pin Rune/Blood versions.
- [ ] Add `compat/UPSTREAM.md`.
- [ ] Decide how the engine sidecar depends on openDJ crates: pinned fork rev or a local path during development.

### Phase 1: engine sidecar

- [ ] Import a folder or playlist into a dedicated database.
- [ ] Analyse tracks and emit feature records (BPM, key, energy, grid, phrases, times).
- [ ] Headless play/pause/seek/skip and preload the next track.
- [ ] Expose the openDJ phrase-aware mix plan for a pair.
- [ ] Terminal test driver and JSON-lines protocol.
- [ ] Record golden fixtures from openDJ ordering/plans.

### Phase 2: Blood brain

- [ ] Read track features and maintain queue/session state.
- [ ] Implement openDJ's baseline orders and compare against fixtures.
- [ ] Next-track picker and fallback when tracks lack analysis.
- [ ] Command the engine; emit state snapshots.
- [ ] Log transitions.
- [ ] Terminal harness for brain + engine without Rune.

### Phase 3: energy-aware ordering experiment

- [ ] Add energy to the ordering cost and set-shaping rules.
- [ ] Test warm-up → peak → cool-down and smooth-energy cases.
- [ ] Compare against the openDJ baseline; keep golden cases for anything that wins.
- [ ] Keep ordering and transition planning independently testable.

### Phase 4: Rune UI

- [ ] Connect to the brain; render snapshots.
- [ ] Start/pause/skip/remove, queue view, now/next, status and warnings.
- [ ] Order mode and simple party configuration.
- [ ] Diagnostic view for BPM/key/energy/phrases and transition logs if useful.

### Phase 5: party readiness

- [ ] Engine fallback when the brain or UI dies.
- [ ] Long-running soak test.
- [ ] Freeze binary/dependencies; test on the party machine.
- [ ] Run at a party and collect logs.
- [ ] Review failures and fix rules.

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
