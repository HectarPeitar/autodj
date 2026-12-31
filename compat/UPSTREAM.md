# Upstream dependencies

Pinned upstream versions, local development overrides, and the policy for reporting problems upstream and tracking workarounds.

## Pins

| Dependency | Licence | Pin | Recorded in |
| --- | --- | --- | --- |
| Rune | MIT | `https://github.com/anomalyco/rune` dev rev `f8bb970ecb55b73fb1ff41a4cf7fc3c613368a6e` | `Cargo.toml`, `Cargo.lock`, `.rune-pin.json` |
| Blood | MIT | `0.0.27` | `blood/brain/package.blood` |
| openDJ | GPL-2.0-or-later | `https://github.com/openwave-studio/opendj` git rev `de162c35015e13c0ce53d83bda2cc0ffeb3a8451` (public/party builds) | `Cargo.toml` (`[workspace.dependencies]` openDJ crates and `[patch.crates-io]` `signalsmith-stretch`), `crates/engine-sidecar/Cargo.toml`, `Cargo.lock` |

Rune and Blood are pre-release, so Rune is pinned to a revision and Blood to a compiler version. autodj's own source is GPL-2.0-or-later; upstream Rune and Blood keep their own licences and notices.

## openDJ local development override

During development openDJ is taken from a local checkout rather than the pinned git rev. Add an ignored `.cargo/config.toml` at the workspace root with `paths` entries, relative to the workspace root:

```toml
paths = [
  "../opendj/crates/engine",
  "../opendj/crates/library",
  "../opendj/crates/app-core",
  "../opendj/crates/control",
]
```

Public and party builds use the pinned upstream git rev. The fork `HectarPeitar/opendj` is used only for an actual blocker that needs a patch, recorded below. Cargo may warn that a local checkout ahead of the pinned rev altered a git dependency's dependency list; that is expected local checkout drift.

## Upstream contribution policy

Rune and Blood currently do not take outside pull requests, and openDJ changes come back from this project later in Phase 6. Contribution is mainly minimal issues and reproducers:

- Keep a tiny standalone repro for every upstream problem, not a link to the whole app.
- File issues with platform, pinned version, expected/actual behaviour and logs.
- Track each issue and workaround in the table below.
- Carry a local patch only if it blocks the party; link the patch from its issue.
- Never block progress on an upstream fix before a party.

## Issues and workarounds

| Component | Issue | Workaround / local patch |
| --- | --- | --- |
| openDJ `signalsmith-stretch` | openDJ's engine crates call `Stretch::preset_default_split`, which only exists in openDJ's patched wrapper (`third_party/signalsmith-stretch`, MIT), enabled through openDJ's workspace `[patch.crates-io]`; canonical `signalsmith-stretch` 0.1.3 lacks it. | Root `Cargo.toml` mirrors openDJ's `signalsmith-stretch` patch from the pinned upstream openDJ rev. Remove once the wrapper exposes `splitComputation` upstream (see `third_party/signalsmith-stretch/OPENDJ.md`). |
| Rune default layout motion | Reordered keyed rows spring to their new layout over several frames; in-app hover/drop local coordinates use the last drawn rect, so a new drag during settle can pick the wrong drop side. Not blocking; full notes and timings in `docs/phase-4-spike.md`. | Set `.motion(Spring::NONE)` (or `frame_motion(Anim::INSTANT)`) on drag-reorder subtrees. |
| Rune `canvas_with` cache | A fresh `canvas_with` each view commit mounts a fresh `ShapeBuilder` and drops the cached `Shape`; the cache only survives when the same builder/LiveShape is reused. Not blocking; see `docs/phase-4-spike.md`. | Wrap `canvas_with` in `memo(id, version, …)`, or use `canvas_live`/`canvas_with_live`. |
| Rune `memo` root key | `memo(id, …)` replaces its root element's key with `id` (debug warning if different). | Pass the desired lookup key as the memo id. |

These Rune rows are non-blocking API/workaround notes from the #36 spike,
not filed upstream issues; tiny standalone repros are deferred until one needs
reporting upstream.
