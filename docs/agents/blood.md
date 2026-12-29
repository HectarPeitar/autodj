# Blood package workflow

The Brain is a Blood package in `blood/brain`; its toolchain is pinned in `blood/brain/package.blood` (0.0.26).

Run commands from `blood/brain`:

- `blood test` — inner loop after edits (skip `check`/`lint` while iterating).
- `blood check` and `blood lint` — finish gate, once at the end.
- `blood build` — when building a binary.
- `blood guide` — syntax and laws; `blood guide std` for stdlib signatures; `blood guide list` for all topics.
