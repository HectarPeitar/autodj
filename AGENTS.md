# autodj

Party auto-DJ and field test for openDJ's beat-grid, phrase, energy, key and Automix algorithms: Rune UI (Rust), Blood Brain, Rust Engine sidecar around openDJ.

- Plan and architecture: [PLAN.md](PLAN.md) — read before changing behaviour or component boundaries.
- Domain terms: [GLOSSARY.md](GLOSSARY.md) and [docs/adr/](docs/adr/).
- Rust workspace builds, tests and parallel worktrees: [docs/agents/rust.md](docs/agents/rust.md) — `-j1`; one Cargo build per shared target-dir.
- Blood package (`blood/brain`) uses the `blood` CLI; see [docs/agents/blood.md](docs/agents/blood.md).

## Agent skills

### Issue tracker

Issues live in GitHub Issues for `HectarPeitar/autodj`. See `docs/agents/issue-tracker.md`.

### Triage labels

Default five-role triage vocabulary. See `docs/agents/triage-labels.md`.

### Domain docs

Single-context: root `GLOSSARY.md` and `docs/adr/`. See `docs/agents/domain.md`.
