# autodj

A small party auto-DJ and a testbed for openDJ's beat-grid, phrase and Automix algorithms.

- **UI:** Rune, in Rust
- **Brain:** Blood, owning queue ordering, energy/key rules and transition policy
- **Engine:** a Rust sidecar around `opendj-engine` for analysis and playback

The app is separate from openDJ. Proven rules and requirements will be ported back to openDJ later.

See [PLAN.md](PLAN.md) for the architecture, scope and build order.

## Status

Phases 1 to 3 are implemented: the Rust Engine sidecar and the Blood Brain run end-to-end over the JSON-lines protocol, covering import and analysis, phrase-aware transitions, playback controls, Queue editing and Pins, looping or stopping at a planned length, Session logs, and the Energy aware ordering experiment with golden fixtures. The Rune UI (Phase 4) is next; its settled design is in [docs/phase-4-ui.md](docs/phase-4-ui.md).

See [PLAN.md](PLAN.md) for the architecture, scope and build order, and [GLOSSARY.md](GLOSSARY.md) for domain terms.

## Run headless

Build the Engine sidecar, terminal driver and Brain (Rust and Blood 0.0.30):

```sh
cargo build -p autodj-terminal-driver -p autodj-engine-sidecar --offline
(cd blood/brain && blood build --dev -o ../../target/debug/autodj-brain)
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

The terminal prints Session snapshots and the log directory; structured logs go to the ignored `logs/<session-id>/brain.jsonl` and `engine.jsonl`. `autodj-terminal-driver` also has one-shot Engine commands (`import`, `library_list`, `analyse`, `reanalyse`, `mix_plan`, `play`, `preload`, `arm`, `next`, `stop`, ...). Library imports add tracks to the persistent Library only; use `add_to_queue` to build the Session Queue. Set `OPENDJ_NO_AUDIO=1` for checks without an audio output device.

## Run the UI

Build the Rune UI alongside the Brain and Engine binaries in `target/debug`, then launch it or render a headless fixture scene:

```sh
cargo build -p autodj-ui-rune --offline
target/debug/autodj-ui-rune
target/debug/autodj-ui-rune --scene playing --snap target/ui-playing.png --size 1280x800
```

Headless scenes include `idle`, `analysing`, `playing`, `settings` and `error` (`--list-scenes` prints them). The UI looks for `autodj-brain` next to its own executable, unless `AUTODJ_BRAIN_PATH` overrides it. On Linux/WSLg the file pickers use the XDG FileChooser portal (`xdg-desktop-portal` plus a backend such as `xdg-desktop-portal-gtk`); Windows uses the native dialog.

### Run the Phase 4 capability spike

`crates/ui-spike` is a throwaway Rune window for the drag/reorder, multi-select,
crossover handle and full-width waveform spike (no product logic is shared with
the UI):

```sh
cargo run -p autodj-ui-spike --offline
target/debug/autodj-ui-spike --scene crossover --snap target/spike.png --size 1280x800
```

Findings, measurements and Rune workarounds are in `docs/phase-4-spike.md`.

Local development resolves the sibling openDJ checkout through `.cargo/config.toml`; see `docs/agents/rust.md` and `docs/agents/blood.md` for build and test notes.

## Licence

autodj's source is GPL-2.0-or-later. The full text of version 2 is in
[LICENSE](LICENSE).
