# Golden fixtures

Recorded outputs of openDJ's ordering and phrase-aware mix-plan code, used as the
oracle for the Blood Brain baseline orders and as Rust tests for the later port.

## Layout

- `ordering_synthetic.json`: deterministic synthetic tracks and all six openDJ
  orders (Shuffle, BPM low to high, BPM high to low, Harmonic path, Smooth flow,
  Reverse) for two cases: unordered (`fixed: 0`) and with a fixed prefix.
- `ordering_recorded.json`: all six orders recorded from local test audio.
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
  markers `fadeStart` / `realStart`).
- `ordering_*.json` cases hold `fixed`, `mixing` (`harmonic` or `fuzzy`),
  `shuffle_seed` and an `orders` map from each order name to the resulting
  track ids. Shuffle uses xorshift64* as openDJ's Automix order action does:
  `state = seed | 1`, then `state ^= state >> 12; state ^= state << 25;
  state ^= state >> 27; state.wrapping_mul(0x2545_f491_4f6c_dd1d) >> 11`.
- `plans_*.json` cases hold outgoing/incoming track ids, optional `paired`
  (`out_seconds`, `in_seconds`, `bars`), expected `in_point`, and expected
  `plan` (`start`, `end`, optional `swap`, `from`) or `null` when no plan fits.
  The cue passed to `plan` is `paired.in_seconds` when paired, else `in_point`.

## Regenerating

Recorded fixtures replay openDJ's own analysis on the local read-only audio
folder (`~/raveform/audio` by default, or `--audio-dir`/`RAVEFORM_AUDIO_DIR`),
taking the first tracks ordered by content hash (default 8, `--tracks N`).
Synthetic fixtures are always rewritten; audio is only read and never copied.

```sh
cargo run --release -p autodj-engine-sidecar --bin record_fixtures -- \
  --audio-dir ~/raveform/audio --tracks 8
```

Verify all committed fixtures against openDJ without audio:

```sh
cargo test -p autodj-engine-sidecar --test golden_fixtures
```
