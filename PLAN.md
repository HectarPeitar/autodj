# autodj plan

## Goal

Build a separate party auto-DJ that can run a dance party without a DJ, and use it as the field test for openDJ's beat-grid, phrase, energy, key and Automix algorithms.

The app is its own product and can change freely. The durable outputs are the tested behaviour, fixtures and requirements that can later be implemented in openDJ. This is not a fork of openDJ; it reuses openDJ's Rust engine as a sidecar.

## Decisions

- **Target: native Windows.** The party build runs on Windows with one stereo main output (no headphone pre-listen, no internet needed), built and tested natively there; WSL is for development and Linux-side checks. Blood's Windows build needs Clang + MSVC Build Tools.
- **UI: Rune**, in Rust. The UI displays state and sends user intents. It contains no queue, policy or audio logic.
- **Brain: Blood.** Pool, queue, ordering, next-track choice, energy/key rules, transition policy, session state and logs live here.
- **Engine: Rust sidecar** wrapping `opendj-engine` and `opendj-library` for import, analysis, playback, decks and mixer. It owns the dedicated Library database and exposes openDJ's phrase-aware mix plan as a query. All real-time audio stays in this process.
- **Transport: JSON lines over stdio.** UI spawns Brain; Brain spawns Engine. Each link starts with a version handshake; commands carry request ids; processes push events. There is no session file, reattach or live crash recovery: if any process or link fails, the music stops with a quick fade and the app is relaunched from scratch.
- **Licence: GPL-2.0-or-later**, matching openDJ. Upstream Rune and Blood toolchains are MIT and keep their own licences and notices.
- The repository is public.

## Shape

```text
Rune UI (Rust)
  render snapshots, send operator intents
        │ JSON lines over stdio (UI spawns Brain)
        ▼
Blood brain
  pool, queue, ordering, next-track pick, energy/key policy, transition rules, logs
        │ JSON lines over stdio (Brain spawns Engine)
        ▼
Rust engine sidecar
  openDJ library/analysis + playback + suggested phrase mix plan
```

The three processes are separate because the UI and Engine are Rust while the Brain is Blood. Any closed link ends the Session: the Engine fades quickly, logs why and exits.

## Ownership

### Rune UI

- Choose or import the initial Pool (folders, playlists, files) and show analysis progress. Start is enabled once at least two tracks are analyzed; the remaining Pool tracks join the Queue as their analysis finishes. Undecodable tracks are reported and excluded. With fewer than two analyzable tracks, Start stays disabled with a warning.
- Start, pause/resume (slight fade), Next, remove/move/add Queue tracks, Stop (fade out and end the Session).
- Add tracks during playback from the Library or by importing new files; once analyzed they go either to the Pool (Brain places them) or to a chosen Queue position (a Pin).
- Queue editing: move/reorder, remove, add. The locked next track cannot be changed during the Preload lock. Changing order mode clears Pins.
- Choose order mode (Energy aware by default, plus Shuffle, BPM low to high, BPM high to low, Harmonic path, Smooth flow, Reverse), planned set length, and Pool.
- Show current and next track, BPM, key, energy, phrase/transition status, Preload lock state, fallback reason, warnings, and analysis/import progress.
- Closing the window ends the Session and exits; while music is playing, ask "Stop music and close?" first.
- Optional later: waveform/phrase view and a diagnostic screen for comparing tracks and annotations.
- Never call the audio engine directly; send intents to the Brain and render snapshots.

### Blood brain

- Own Pool and Queue, including Pins and the Preload lock.
- Ordering: openDJ's six orders as baselines, plus Energy aware as the default mode, using openDJ's fixed 1–10 energy rating.
- Next-track selection, including reactive picks when a track is skipped or the Queue changes, and fallback when tracks lack analysis.
- Energy arc: warm-up, build, peak and cool-down across the Session, with smaller waves on long runs; optional planned set length, editable mid-Session.
- Artist rule: never schedule the same artist back-to-back while another artist is available; treat recent repeats as a soft penalty; repeat only when the Pool leaves no choice.
- Session ending: with no planned length, a new pass over the Pool starts in a fresh order (avoiding immediate repeats); when a planned length is set, finish the cool-down and stop at the planned end. Cool down when the Pool is nearly exhausted.
- Transition policy: choose the mix plan or fallback for the chosen next track, arm it with the Engine, and write status text and warnings. Use openDJ's phrase-aware plan when available and the Default fade otherwise.
- Request the phrase-aware mix plan for a pair from the Engine; keep transition planning separate from ordering.
- Session state and structured logs; never open the Library database or touch audio.

### Rust engine sidecar

- Own the dedicated Library database: only the Engine opens it, and it is never the DJ's live openDJ library during experiments.
- Import folders, playlists and files; run analysis and report BPM, key, energy rating and curve, beat grid, phrases, duration, sound start/end, markers and available mix points, with analysis progress.
- Play, pause/resume, seek, Next, preload the next track, and execute an armed transition plan with beat-matching and crossfades on openDJ's decks and mixer, using the Windows default output device.
- Start an armed plan automatically at its mix point and report progress; pause/resume with a slight fade; stop with a fade.
- Expose openDJ's phrase-aware Automix plan for a pair of tracks.
- Emit events: track finished, transition progress, audio errors, analysis progress.
- Provide a terminal driver for testing without Rune or Blood.
- If its link to the Brain closes, fade quickly, log the reason and exit.

## Taking from openDJ

| What | openDJ source | Use in autodj |
| --- | --- | --- |
| Energy analysis | `crates/engine/src/energy.rs` | Engine sidecar; exposed to the brain |
| Key detection and Camelot mixing | `crates/engine/src/key.rs` | Engine sidecar; compatibility rules in the brain |
| Queue orders: Shuffle, BPM low to high, BPM high to low, Harmonic path, Smooth flow, Reverse | `crates/engine/src/mix_order.rs` | Baseline ordering in the brain |
| Dynamic next-track picker | `crates/app/src/keep_going.rs` | Baseline for skip/queue exhaustion |
| Phrase-aware Automix plan | `crates/app-core/src/automix_phrases.rs` | Engine query for v1; transition policy is the brain's |
| Beat grid and phrase detection | `crates/engine/src/beats.rs`, `phrases.rs`, `gridfit.rs` | Engine sidecar, not rewritten in Blood |

Do not rewrite beat/phrase detection or audio decoding in Blood for this prototype: the party should exercise openDJ's existing algorithms. The new experiment is the policy layer above them.

Keep Rust fixtures of openDJ's ordering and transition plans as an oracle. When the brain implements an order, compare its output with the fixture before trusting it. Those fixtures also become the Rust tests for the later port.

## Ordering and transitions

Treat these as separate problems:

1. **Ordering** decides which tracks come next.
2. **Transition planning** decides where and how the next track is mixed in.

Ordering:

- openDJ's six orders stay untouched as baseline modes.
- **Energy aware** is a separate, default order mode: it shapes the Queue along the Energy arc using the fixed 1–10 energy rating, avoids large energy jumps unless requested, balances energy direction with key steps and tempo jumps, keeps artist variety, and explains every choice in the log.
- Manual Queue moves and inserts become Pins and survive automatic re-planning until the order mode changes. Tracks added to the Pool are placed by the Brain.
- Long runs rise and fall in waves rather than following one monotone ramp.

Transitions:

- Preload the next track onto the idle deck as soon as it is chosen and arm its plan.
- The Preload lock starts 60 seconds before the mix point and lasts until the transition starts; only the preloaded next track and its plan are locked (the rest of the Queue stays editable). If the mix point is already inside that window when a track is preloaded, it locks immediately.
- The Brain chooses the plan or fallback for the pair and arms it; the Engine starts the mix at the mix point automatically and reports progress. The Brain can cancel/replace it or trigger Next.
- Next triggers a fresh transition at the nearest usable phrase boundary at or after the current playback position, with a mix length that fits before the track ends, falling back to the Default fade if no boundary fits.
- Tracks missing optional analysis still play with the Default fade and a warning; undecodable tracks are excluded from the Pool.
- Pause/resume uses a slight fade; Stop fades out and ends the Session.

Every transition log records the outgoing and incoming track, the chosen points, phrase kinds, energy/key/BPM, rule or fallback used, actual mix length, whether the DJ skipped it and any audio error.

## Reliability for parties

- Audio runs only in the engine process and uses openDJ's decks, mixer and output path (Windows default output device).
- Preload the next track well before the transition and keep a safe default fade when analysis is missing.
- There is no live crash recovery: if any process or link fails, the music stops with a quick fade; relaunch and start fresh. Keep a plain fallback playlist for manual use while restarting.
- Test several hours before the first party, including missing analysis, short tracks, tempo jumps, removed upcoming tracks and closing the UI or Brain.
- Build and test the Windows binaries natively on Windows; freeze the tested binary and dependencies before the event.
- Keep a terminal driver. Log everything under the ignored `logs/<session-id>/` (`brain.jsonl` for intents, ordering and transition decisions, warnings; `engine.jsonl` for commands, playback/transition events and errors), collect the logs after the party and turn failures into tests and fixtures.

## Rune and Blood experiments

Rune and Blood are both pre-release. Pin Rune to a revision and Blood to a compiler version (Blood 0.0.26), and record the versions in the repo (`Cargo.lock` and `compat/UPSTREAM.md`).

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
├─ PLAN.md
├─ GLOSSARY.md
├─ README.md
├─ LICENSE
├─ docs/
│  └─ adr/                   architecture decisions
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

- [ ] Create the Rust workspace, pin Rune to a `dev` revision and Blood to 0.0.26; record in `compat/UPSTREAM.md`.
- [ ] Add `compat/UPSTREAM.md`.
- [ ] Set up the openDJ dependency: local path during development, pinned public git rev for builds.

### Phase 1: engine sidecar

- [ ] Import a folder, playlist or files into a dedicated database.
- [ ] Analyse tracks and emit feature records plus analysis progress (BPM, key, energy, grid, phrases, times).
- [ ] Headless play/pause/resume/seek/next, preload the next track, and stop with a fade using the Windows default output device.
- [ ] Expose the openDJ phrase-aware mix plan for a pair.
- [ ] Terminal test driver and versioned JSON-lines protocol (handshake, request ids, events).
- [ ] Record golden fixtures from openDJ ordering/plans.

### Phase 2: Blood brain

- [ ] Read track features and maintain Pool, Queue, Pins, Preload lock and Session state.
- [ ] Implement openDJ's six baseline orders and compare against fixtures.
- [ ] Next-track picker and default-fade fallback when tracks lack analysis.
- [ ] Arm transition plans with the Engine; handle Next, pause, queue edits and warnings.
- [ ] Gate Start on two analyzed tracks; loop the Pool or stop at the planned end.
- [ ] Log decisions and transitions; terminal harness for brain + engine without Rune.

### Phase 3: energy-aware ordering experiment

- [ ] Add the Energy aware order mode (default) with the fixed energy rating and set-shaping rules.
- [ ] Test warm-up → peak → cool-down, long-run waves and smooth-energy cases.
- [ ] Implement the artist rule and Pins across re-planning.
- [ ] Compare against the openDJ baseline; keep golden cases for anything that wins.
- [ ] Keep ordering and transition planning independently testable.

### Phase 4: Rune UI

- [ ] Connect to the brain over stdio; render snapshots and send intents.
- [ ] Pool selection/import with analysis progress; Start gating on two analyzed tracks.
- [ ] Now/next, Queue view and editing (move/add/remove/Pins/Preload lock), pause/Next/Stop.
- [ ] Order mode (Energy aware default) and planned set length configuration.
- [ ] Close confirmation while playing; status, warnings and fallback reason.
- [ ] Diagnostic view for BPM/key/energy/phrases and transition logs if useful.

### Phase 5: party readiness

- [ ] Verify quick-fade stop on link loss and close confirmation.
- [ ] Long-running soak test.
- [ ] Build and freeze Windows binaries/dependencies; test on the party machine.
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
- Surviving crashes, live UI/Brain reconnect, session handoff or playback without the Brain.
