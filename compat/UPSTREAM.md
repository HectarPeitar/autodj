# Upstream dependencies

Pinned upstream versions, local development overrides, and the policy for reporting problems upstream and tracking workarounds.

## Pins

| Dependency | Licence | Pin | Recorded in |
| --- | --- | --- | --- |
| Rune | MIT | `https://github.com/anomalyco/rune` dev rev `f8bb970ecb55b73fb1ff41a4cf7fc3c613368a6e` | `Cargo.toml`, `Cargo.lock`, `.rune-pin.json` |
| Blood | MIT | `0.0.26` | `blood/brain/package.blood` |
| openDJ | GPL-2.0-or-later | `https://github.com/openwave-studio/opendj` git rev `de162c35015e13c0ce53d83bda2cc0ffeb3a8451` (public/party builds) | `Cargo.toml` |

Rune and Blood are pre-release, so Rune is pinned to a revision and Blood to a compiler version. autodj's own source is GPL-2.0-or-later; upstream Rune and Blood keep their own licences and notices.

## openDJ local development override

During development openDJ is taken from a local checkout rather than the pinned git rev. Add an ignored `.cargo/config.toml` at the workspace root with `paths` entries, relative to the workspace root:

```toml
paths = [
  "../opendj/crates/engine",
  "../opendj/crates/library",
  "../opendj/crates/app-core",
]
```

Public and party builds use the pinned upstream git rev. The fork `HectarPeitar/opendj` is used only for an actual blocker that needs a patch, recorded below.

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

None yet.
