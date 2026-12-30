# Rust workspace workflow

Run Cargo from the repo root.

- `cargo test --workspace -j1` — full test suite finish gate. Add `--offline` when dependencies are already cached. Keep `-j1`: parallel linking of the openDJ/burn debug test binaries spawns many `rust-lld` processes and can stall for 30+ minutes on a memory-tight machine; serial linking and tests finish in a few minutes.
- `cargo test -p autodj-protocol --offline` — fast inner loop for protocol changes.
- `cargo check --workspace --offline` — typecheck.

`.cargo/config.toml` is local-only (gitignored) and points at sibling `../opendj` checkouts. Cargo's warnings about path overrides causing spurious recompiles are expected. Keep `[build] jobs = 1` in that file if you want plain Cargo commands to link serially too.
