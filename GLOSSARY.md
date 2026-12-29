# autodj

A separate party auto-DJ and testbed for openDJ's beat-grid, phrase, energy, key and Automix algorithms. This context covers the cooperating components and the party they run.

## Components

**UI**:
The Rune desktop process that renders **Brain** snapshots and sends operator intents. It holds no queue, policy or audio logic.
_Avoid_: app, frontend, Rune (for the component)

**Brain**:
The Blood process that owns the **Pool**, **Queue**, ordering, energy and transition policy, **Session** state and logs.

**Engine**:
The Rust sidecar around openDJ that owns the **Library**, analysis, playback, decks and mixer, and executes transition plans. All real-time audio stays inside it.

## Party

**Library**:
The dedicated collection of imported tracks and their analysis, owned by the **Engine**. It is separate from any live openDJ library.
_Avoid_: database, DJ library

**Pool**:
The **Library** tracks the operator has made eligible for the current **Session**; the **Brain** only schedules tracks from the pool.

**Queue**:
The **Brain**'s ordered list of tracks still to play in a **Session**, not including the current track. The operator can add, move or remove upcoming tracks, except where the **Preload lock** applies.

**Pin**:
An operator-chosen placement in the **Queue** that survives automatic re-planning until the order mode changes.

**Session**:
One continuous party run, with its own **Pool**, **Queue**, current track, transitions and logs, driven by one **Brain**.

**Preload**:
Load the next track onto the idle deck and arm its transition plan before it is due.
_Avoid_: pre-cue, cue

**Preload lock**:
The guard period before an armed transition in which the preloaded next track and its plan cannot be removed, moved or replaced.

**Mix point**:
The point in the outgoing track where the incoming track starts mixing in.

**Default fade**:
The **Engine**'s built-in transition, used when no armed transition plan is available, for example when a track lacks the analysis a phrase mix needs.

**Energy rating**:
openDJ's fixed 1–10 energy score for a track, used by the **Brain** for ordering, the **Energy arc** and display.

**Energy arc**:
The target energy shape of a **Session**: warm-up, build, peak and cool-down, with smaller waves inside on long runs.

**Order mode**:
A named rule set that orders the **Pool** into the **Queue**. openDJ's six orders (Shuffle, BPM low to high, BPM high to low, Harmonic path, Smooth flow, Reverse) are the baselines; **Energy aware** is a separate mode.

**Energy aware**:
The **Order mode** that shapes the **Queue** along the **Energy arc**; the default order mode.
