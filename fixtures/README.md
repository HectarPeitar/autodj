# Golden fixtures

Golden fixtures for openDJ's ordering and phrase-aware mix-plan code and for the
Brain's Energy aware ordering, used as the oracle for baseline orders and
comparison tests without audio.

## Layout

- `ordering_synthetic.json`: deterministic synthetic tracks and all six openDJ
  orders (Shuffle, BPM low to high, BPM high to low, Harmonic path, Smooth flow,
  Reverse) for two cases: unordered (`fixed: 0`) and with a fixed prefix.
- `ordering_recorded.json`: all six orders recorded from local test audio.
- `ordering_energy_aware.json`: deterministic synthetic Pools for the Brain's
  Energy aware mode and its comparison against the Smooth flow baseline. Cases
  cover warm-up → peak → cool-down, long-run waves, smooth-energy pools, artist
  variety, missing ratings and narrow ratings. They are hand-maintained rather
  than recorded from openDJ; the Brain ordering tests verify Energy aware and
  Smooth flow outputs against them without audio.
- `plans_synthetic.json`: deterministic synthetic tracks covering every
  phrase-plan source (Outro, Phrase, Imported, Paired), a no-plan case, bass
  swap, and incoming cue points (bar line, pickup, imported real start).
- `plans_recorded.json`: representative phrase-aware plans and incoming cue
  points recorded from pairs of local test audio tracks.

## Format

All fixtures are JSON with `"format_version": 1`.

- Tracks are keyed only by stable id: `sha256:<hex>` (SHA-256 of the file's
  bytes) for recorded audio, or `synthetic:<name>` for deterministic tracks.
  No filename, title, video id, path or raveform metadata is stored.
- Track features: `bpm`, optional Camelot `key` (`"8A"`), `duration`,
  optional `first_beat`, optional `grid` (openDJ `BeatGrid::to_text`),
  optional `sound_start` / `sound_end` (openDJ Automix silence threshold),
  and `markers` (`phrase` markers with openDJ phrase names, or `automix`
  markers `fadeStart` / `realStart`). Energy aware tracks also carry optional
  `energy_rating` (openDJ's fixed 1–10 integer; omitted means missing) and
  optional `artist` (an opaque token such as `"artist-a"`; omitted means
  unknown). The baseline `ordering_*.json` and `plans_*.json` tracks omit both
  fields.
- The baseline `ordering_synthetic.json` and `ordering_recorded.json` cases
  hold `fixed`, `mixing` (`harmonic` or `fuzzy`), `shuffle_seed` and an
  `orders` map from each order name to the resulting track ids. Shuffle uses
  xorshift64* as openDJ's Automix order action does:
  `state = seed | 1`, then `state ^= state >> 12; state ^= state << 25;
  state ^= state >> 27; state.wrapping_mul(0x2545_f491_4f6c_dd1d) >> 11`.
- `ordering_energy_aware.json` cases hold `name`, `pool` (the Pool track ids),
  `mixing`, optional `planned_length_seconds`, and expected `energy_aware` and
  `smooth_flow` order lists. Blood tests verify the Energy aware order against
  every case and compare it with Smooth flow on the same Pool using Energy-arc
  fit, large energy jumps, key/tempo continuity and Artist rule adherence.
- `plans_*.json` cases hold outgoing/incoming track ids, optional `paired`
  (`out_seconds`, `in_seconds`, `bars`), expected `in_point`, and expected
  `plan` (`start`, `end`, optional `swap`, `from`) or `null` when no plan fits.
  The cue passed to `plan` is `paired.in_seconds` when paired, else `in_point`.

## Regenerating

Recorded fixtures replay openDJ's own analysis on the local read-only audio
folder (`~/raveform/audio` by default, or `--audio-dir`/`RAVEFORM_AUDIO_DIR`),
taking the first tracks ordered by content hash (default 8, `--tracks N`).
The synthetic baseline fixtures are always rewritten; `ordering_energy_aware.json`
is maintained by hand. Audio is only read and never copied.

```sh
cargo run --release -p autodj-engine-sidecar --bin record_fixtures -- \
  --audio-dir ~/raveform/audio --tracks 8
```

Verify all committed fixtures against openDJ without audio:

```sh
cargo test -p autodj-engine-sidecar --test golden_fixtures
```
