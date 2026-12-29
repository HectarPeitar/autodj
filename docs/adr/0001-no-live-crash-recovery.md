# Crashes end the party; no live recovery

The UI (Rust), Brain (Blood) and Engine (Rust) are separate processes that talk over stdio JSON lines, with the UI spawning the Brain and the Brain spawning the Engine. Any process or link failure ends the Session: the Engine fades quickly and exits, and the operator relaunches from scratch. We explored and rejected a reconnecting UI (loopback port or session folder with state files), Engine fallback playback after Brain loss, and session handoff; they added state, transport and recovery machinery we do not want in this testbed. A relaunch after a crash is acceptable for v1.

**Considered Options**
- Reconnecting UI via local socket or session-folder snapshots/lock files
- Engine finishing the current and preloaded next track with a default fade after Brain loss
- Session state persistence and automatic Brain restart with Engine handoff

**Consequences**
- No session files, reattach contract or crash recovery code.
- The Engine still fades quickly rather than cutting off abruptly, and all failures are logged.
