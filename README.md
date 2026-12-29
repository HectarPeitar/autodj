# autodj

A small party auto-DJ and a testbed for openDJ's beat-grid, phrase and Automix algorithms.

- **UI:** Rune, in Rust
- **Brain:** Blood, owning queue ordering, energy/key rules and transition policy
- **Engine:** a Rust sidecar around `opendj-engine` for analysis and playback

The app is separate from openDJ. Proven rules and requirements will be ported back to openDJ later.

See [PLAN.md](PLAN.md) for the architecture, scope and build order.

## Status

Early setup. The architecture is still being worked out.

## Licence

autodj's source is GPL-2.0-or-later. The full text of version 2 is in
[LICENSE](LICENSE).
