# Engine owns the Library; Brain owns policy over the protocol

The dedicated Library database is opened only by the Engine; the Blood Brain never reads SQLite or touches audio. Track features, analysis progress and playback/transition events reach the Brain as protocol messages, and the Brain commands playback through the Engine. Keeping storage and audio inside the Rust sidecar preserves openDJ's schema and audio code where it already works, at the cost of carrying a feature copy across the protocol.

**Considered Options**
- Brain reading the SQLite Library directly (couples Blood to openDJ's schema and file locking)
- Brain analysing or decoding tracks itself (forbidden: real-time audio and analysis stay in the Engine)

**Consequences**
- The protocol carries track feature records and analysis progress events.
- The Engine is the only component that migrates or versions the Library schema.
