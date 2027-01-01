# Blood package workflow

The Brain is a Blood package in `blood/brain`; its toolchain is pinned in `blood/brain/package.blood` (0.0.30).

Run commands from `blood/brain`:

- `blood test` — inner loop after edits (skip `check`/`lint` while iterating).
- `blood check` and `blood lint` — finish gate, once at the end.
- `blood build` — when building a binary.
- `blood guide` — syntax and laws; `blood guide std` for stdlib signatures; `blood guide list` for all topics.

## Offline references

The pinned toolchain ships guides at `~/.blood/toolchains/v0.0.30/share/guide/` and the agent reference at `~/.blood/toolchains/v0.0.30/share/skill/SKILL.md`; `blood guide` exposes the same material. Read `effects.md`, `testing.md`, `traps.md` and `SKILL.md` before guessing at services or derives.

## Gotchas

- JSON derives: `@std.Json(tag: "type", rename_all: "snake_case")` flattens inline enum variant fields into the envelope; keep variant fields inline.
- Mark fields that must disappear when unchanged or absent with `@std.Json(omit_empty: true)`. `std.FieldPatch` distinguishes `.Unchanged`, `.Set` and `.Clear`; `.Clear` encodes as `null`.
- Blood JSON output follows struct field order; fixture re-encode tests compare bytes, so keep field order aligned with the shared fixtures.
- Tests cannot declare `needs`; wrap the body in `provide { std.sys.SystemFs } { ... }` (the package `caps` must include `.Fs`).
- Closures cannot forward `fails E`; use `match`/`try` directly. Views escaping a lender need `.clone()`.
- `blood lint` reports `unmarked_copy` on copy-only value structs; add `@derive(Copy)` (it is not autofixable). Package-root `blood-lint.json` supports `{"allow": [...]}`; `blood/brain` allows `unwired_export` until the Brain wires the protocol exports.
