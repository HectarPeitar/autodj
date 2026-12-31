# Rust workspace workflow

Run Cargo from the repo root.

- `cargo test --workspace --locked -j1` — full test suite finish gate, run once on the integration checkout after merges. Add `--offline` when dependencies are already cached. Keep `-j1`: parallel linking of the openDJ/burn debug test binaries spawns many `rust-lld` processes and can stall for 30+ minutes on a memory-tight machine; serial linking and tests finish in a few minutes.
- `cargo test -p autodj-protocol --offline` — fast inner loop for protocol changes.
- `cargo check --workspace --offline` — typecheck.

`.cargo/config.toml` is local-only (gitignored) and points at sibling `../opendj` checkouts. Cargo's warnings about path overrides causing spurious recompiles are expected. Keep `[build] jobs = 1` in that file if you want plain Cargo commands to link serially too.

## Parallel worktrees

- Create worktrees with `scripts/worktree-setup.sh <path> <branch> [<start-point>]`. It writes the worktree's own `.cargo/config.toml` with absolute openDJ paths, `jobs = 1`, and `target-dir` pointing at the main checkout's `target/`. The main checkout's relative `../opendj` paths do not resolve from worktrees outside the repo.
- Cargo takes an exclusive lock on `target/`: while one worktree builds, Cargo in another worktree blocks on `Blocking waiting for file lock on build directory` until it frees. That is expected, not a hang. Do not work around it with a fresh `CARGO_TARGET_DIR`, a copied target dir, or another toolchain — a fresh target dir rebuilds Rune and the workspace from scratch (10+ minutes and heavy RAM).
- In parallel ticket worktrees, run only the tests for the affected package and targets. Leave `cargo test --workspace --locked -j1` to the integration checkout.
- `blood test`, `blood check` and `blood lint` don't use Cargo and can run alongside any build.
