# autodj

**An automatic DJ for a coffee shop or a restaurant, or a light bit of software for a DJ who wants hands-off mixing — like a wedding DJ during cocktail hour.**

Point it at your music and autodj builds a set and mixes it for you, using openDJ's beat-grid, key and phrase analysis. It runs as a small dark desktop window, and can also run headless.

It is a separate app, not a fork of openDJ. The tested ordering and transition rules are meant to be ported back to openDJ later.

![autodj](docs/screenshot.png)

## What's in it

- **Library**: import files or folders; every track is analysed once for BPM, key, energy, phrase grid, waveform summary and cover art, and kept across launches.
- **Crates**: named, unordered sets of Library tracks prepared ahead of time. Adding, editing or deleting a Crate never changes the Queue.
- **Queue and Pins**: build the upcoming Queue from tracks or Crates, drag to reorder, pin the opener or any track that must keep its slot.
- **Order queue**: Energy-aware ordering (the default) shapes the set, respects Pins and keeps the same artist apart. Smooth flow ordering is also in the Brain for comparison.
- **Automix**: phrase-aware transitions with a Default fade fallback when a track lacks analysis; the next track is preloaded and locked, keylock stays on both decks, and tempo returns to native after a transition.
- **Waveforms**: full-track 3-band overview strips with phrase bands and mix markers, a live aligned crossover preview while armed, and mini waveforms on both decks.
- **Playback controls**: Start, Pause/Resume, Next and Stop; a planned set length lands the final track near the target and lets it play out; Repeat or Stop when the Queue drains; master gain with a stereo VU meter.
- **Settings and logs**: Queue-end behaviour persists across launches; Settings shows the log folder, audio/engine status and versions. Every session writes structured `brain.jsonl` and `engine.jsonl` logs.

## How it works

- **UI**: Rune, in Rust
- **Brain**: Blood, owning queue ordering, energy/key rules and transition policy
- **Engine**: a Rust sidecar around `opendj-engine` for analysis and playback

The three talk over a versioned JSON-lines protocol. `crates/terminal-driver` drives the Brain and Engine without a UI, so the whole flow can run headless.

## Status

Phases 1 to 4 are in place: import and analysis, explicit Library and Crate storage, phrase-aware Automix, the Rune UI with waveforms, Queue and Pins, ordering, planned length and Queue-end settings. Still open are manual crossover adjustment for armed phrase plans, an optional diagnostics view, the three-process smoke flow on Windows, and the Phase 5 checks (Windows build, soak test, real audio and party test).

See [PLAN.md](PLAN.md) for the architecture, scope and build order, [GLOSSARY.md](GLOSSARY.md) for domain terms, and [docs/phase-4-ui.md](docs/phase-4-ui.md) for the UI design.

## Building and running

Needs a recent stable Rust toolchain, [Blood](https://blood-lang.org) 0.0.30 for the Brain, and an audio output device. On Linux, install the same system packages openDJ needs:

```sh
sudo apt install libasound2-dev libpipewire-0.3-dev libdbus-1-dev pkg-config clang libclang-dev
```

Build the Brain, Engine sidecar, terminal driver and Rune UI:

```sh
(cd blood/brain && blood build --dev -o ../../target/debug/autodj-brain)
cargo build -p autodj-ui-rune -p autodj-engine-sidecar -p autodj-terminal-driver --offline
```

Launch the UI:

```sh
target/debug/autodj-ui-rune
```

The UI finds `autodj-brain` next to its own executable unless `AUTODJ_BRAIN_PATH` overrides it. On Linux/WSLg the file pickers use the XDG FileChooser portal (`xdg-desktop-portal` plus a backend such as `xdg-desktop-portal-gtk`); Windows uses the native dialog. Set `OPENDJ_NO_AUDIO=1` to run checks without an audio output device.

Render a headless scene instead of opening a window:

```sh
target/debug/autodj-ui-rune --scene playing --snap target/ui-playing.png --size 1280x800
```

`--list-scenes` prints the available scenes (`idle`, `analysing`, `playing`, `settings`, `error`, and more).

### Run headless

```sh
target/debug/autodj-terminal-driver brain
```

Send terminal intents on stdin, for example:

```text
import_library /path/to/tracks
wait 2000
reanalyse_tracks 1000000
start
next
add_to_queue 3
queue_crate 1
set_planned_length 3600
pause
resume
stop
```

The terminal prints Session snapshots and the log directory; structured logs go to the ignored `logs/<session-id>/brain.jsonl` and `engine.jsonl`. `autodj-terminal-driver` also has one-shot Engine commands (`import`, `library_list`, `analyse`, `reanalyse`, `mix_plan`, `play`, `preload`, `arm`, `next`, `stop`, ...). Library imports add tracks to the persistent Library only; use `add_to_queue` to build the Session Queue.

Local development can resolve a sibling openDJ checkout through `.cargo/config.toml`; see [docs/agents/rust.md](docs/agents/rust.md) and [docs/agents/blood.md](docs/agents/blood.md) for build and test notes.

## Built on openDJ

autodj uses openDJ's engine, library and crate storage, and its beat-grid, phrase and Automix planning. openDJ is a separate project, not affiliated with or endorsed by this one.

## Licence

autodj's source is GPL-2.0-or-later. The full text of version 2 is in [LICENSE](LICENSE).
