# autodj

A separate party auto-DJ and testbed for openDJ's beat-grid, phrase, energy, key and Automix algorithms. This context covers the cooperating components, the DJ vocabulary they use and the party they run.

## Components

**UI**:
The Rune desktop process that renders **Brain** snapshots and sends operator intents. It holds no queue, policy or audio logic.
_Avoid_: app, frontend, Rune (for the component)

**Brain**:
The Blood process that owns the **Pool**, **Queue**, ordering, energy and transition policy, **Session** state and logs.

**Engine**:
The Rust sidecar around openDJ that owns the **Library**, analysis, playback, **Deck**s and **Mixer**, and executes **Mix plan**s. All real-time audio stays inside it.

## Party

**Track**:
A single piece of music in the **Library**.
_Avoid_: song

**Library**:
The dedicated collection of imported **Track**s, their analysis and **Crate**s, owned by the **Engine**. It is separate from any live openDJ library.
_Avoid_: database, DJ library

**Crate**:
A named, persistent collection of **Track**s in the **Library**, kept for planning parties ahead of time. A **Crate** has no order of its own, holds each **Track** at most once, and a **Track** may be in many **Crate**s. **Crate**s persist across launches and are never changed by a **Session**.
_Avoid_: playlist, pool (for a stored collection)

**Pool**:
The **Track**s of the current **Session**: those in the **Queue** when it starts, the current **Track**, and any **Track** the operator later adds to the **Queue**. Nothing enters the **Pool** from a **Crate** without an explicit operator queue action.

**Queue**:
The **Brain**'s ordered list of **Track**s still to play in a **Session**, not including the current **Track**. The operator builds it explicitly from the **Library** or **Crate**s and edits it by adding, moving or removing entries, except where the **Preload lock** applies. **Energy aware** orders the part after the latest **Pin**.

**Pin**:
An operator-chosen placement in the **Queue** that survives ordering. Before Play only a **Track** dragged to position 0 is a **Pin** (the opener and the starting point of the ordering calculation); while playing, dragging a row to a new position pins it there. The rows up to and including the latest **Pin** keep their slots under ordering; only the rows after the latest **Pin** are reordered. Manual moves can cross or overwrite **Pin**s; existing **Pin**s shift with their rows.

**Pass**:
One traversal of the **Pool** through the **Queue**. When the **Queue** runs out without a **Planned set length**, the **Queue end behaviour** either ends the **Session** or starts a fresh **Pass** over the **Track**s already played in the **Session**, in a new order with no **Pin**s.

**Session**:
One continuous party run, with its own **Pool**, **Queue**, current **Track**, transitions and logs, driven by one **Brain**.

**Planned set length**:
An optional target duration for a **Session**. When set, the **Brain** chooses the natural end of a **Track** closest to that target instead of starting another **Pass**: it clears the remaining **Queue** entries, never cuts the playing **Track**, and ends the **Session** when that final **Track** finishes.

**Queue end behaviour**:
The **Session** rule for what happens when the **Queue** runs out without a **Planned set length**: **Repeat** replays the **Track**s already played in the **Session** in a fresh **Pass**; **Stop** ends the **Session**.

## Track structure and analysis

**Tempo**:
The speed of a **Track**'s beat, in beats per minute (BPM).
_Avoid_: rate

**Beat**:
One pulse of a **Track**'s rhythm; the unit of the **Beat grid** and **Tempo**.

**Bar**:
A group of beats, usually four, starting on a **Downbeat**.
_Avoid_: measure

**Beat grid**:
The map of a **Track**'s beats, bars and tempo changes over time.

**Downbeat**:
The first beat of a **Bar**.

**Pickup**:
An opening before bar 1 of a **Track**; the **Beat grid** can start after it.

**Sound start**:
The first audible point in a **Track**, after any leading silence.

**Sound end**:
The last audible point in a **Track**, before any trailing silence.

**Key**:
The musical key of a **Track**, written on the **Camelot wheel** (`8A`) or as note names.

**Camelot wheel**:
A 12-number key wheel with a minor (A) and a major (B) ring; the keys sharing a number are relative.

**Harmonic mixing**:
The rule that keys mix when they are the same, relative, or neighbouring numbers on the same ring.

**Fuzzy mixing**:
**Harmonic mixing** relaxed to allow neighbouring numbers on the other ring too.

**Phrase**:
A whole-bar section of a **Track** with a musical role and a **Phrase kind**; openDJ detects them on the **Beat grid** and uses their boundaries for mixing.
_Avoid_: section, part

**Phrase kind**:
The musical role of a **Phrase**: the fifteen openDJ section kinds in two families plus **Trim**. Sung phrases take song-part kinds (**Intro**, **Verse**, **Pre-Chorus**, **Chorus**, **Post-Chorus**, **Bridge**, **Instrumental**, **Interlude**, **Outro**); unsung phrases take energy-part kinds (**Break**, **Breakdown**, **Buildup**, **Drop**, **Groove**).

**Intro**:
The opening **Phrase** of a **Track**, starting on the first bar of music after any leading **Trim**.

**Verse**:
A sung **Phrase** that returns with different words, lower than the **Chorus**.

**Pre-Chorus**:
A sung **Phrase** of 4 to 8 bars that rises into every **Chorus**.

**Chorus**:
The sung **Phrase** that returns most often and is loudest of the sung parts.

**Post-Chorus**:
A **Phrase** right after a **Chorus** that repeats its hook.

**Bridge**:
A **Phrase** heard once, late in a song, unlike the **Verse** and **Chorus**.

**Instrumental**:
A **Phrase** inside a sung **Track** where the song's melody plays without vocals.

**Interlude**:
A short, quieter **Phrase** between song parts.

**Outro**:
The closing **Phrase** of a **Track**, before any trailing **Trim**.

**Break**:
A short stop of up to 4 bars where the rhythm carries on.

**Breakdown**:
A **Phrase** of 8 bars or more with drums and bass out.
_Avoid_: down

**Buildup**:
The rising last **Phrase** before a **Drop**, at most 8 bars (16 when it rises the whole way).
_Avoid_: build, up

**Drop**:
The peak **Phrase** of a **Track**, usually after a **Buildup** or **Break**.

**Groove**:
A repeating, full **Phrase** without vocals that is not the peak.

**Trim**:
Sound before the first bar of music or after the music ends: count-in, silence, noise or a stray bar.

**Marker**:
A saved point or span on a **Track**: a **Phrase**, an imported **Mix in** or **Mix out**, a named section or a key change.

**Track features**:
The analysis the **Engine** holds for a **Track**: **Tempo**, **Key**, **Energy rating** and **Energy curve**, length, **Beat grid**, **Phrase**s, **Sound start** and **Sound end**, **Marker**s and mix points.

**Energy rating**:
openDJ's fixed 1–10 intensity score for a **Track**, used by the **Brain** for ordering, the **Energy arc** and display.

**Energy curve**:
The **Energy rating** of a **Track** over time, window by window.

## Mixing and transitions

**Deck**:
One playback channel in the **Engine**; it plays the current **Track** or holds the preloaded next one.

**Mixer**:
The **Engine**'s stage that blends **Deck**s into the **Main output**.

**Main output**:
The stereo output sent to the party's speakers.

**Crossfader**:
The **Mixer** control that sets how much of each **Deck** reaches the **Main output**.

**Beatmatching**:
Matching the **Tempo** and beat alignment of two **Track**s so they play as one during a **Transition**.

**Keylock**:
The playback setting that keeps a **Track**'s **Key** unchanged when its **Tempo** is shifted. Both **Deck**s play with **Keylock** on so **Beatmatching** and **Tempo reset** do not change the heard **Key**.

**Tempo reset**:
The return of the playing **Deck**'s **Tempo** to the **Track**'s own BPM after a **Transition**, at 0.5% a second, using openDJ's rate reset with **Keylock** on.

**Transition**:
The change from the outgoing **Track** to the incoming one; the **Engine** executes it from an armed **Mix plan** or the **Default fade**.

**Mix in**:
The point in the incoming **Track** where its playback starts during a **Transition**.
_Avoid_: in point
Protocol field: `in_point` (matching the **Mix plan** field); the incoming overlap end is `in_end`. UI labels stay Mix in / Overlap ends.

**Mix out**:
The point in the outgoing **Track** where the **Transition** out of it starts.
_Avoid_: out point, fade start

**Mix point**:
The outgoing **Mix out** of an armed **Transition**: the point in the outgoing **Track** where the incoming **Track** starts mixing in.

**Mix end**:
The point in the outgoing **Track** where the armed **Transition** ends.

**Mix length**:
The span of a **Transition** from **Mix point** to **Mix end**, in bars or seconds.

**Mix plan**:
openDJ's phrase-aware plan for mixing one **Track** into another: **Mix point**, **Mix end**, **Mix in**, optional **Bass swap** and the phrases on either side.
_Avoid_: phrase plan, transition plan

**Default fade**:
The **Engine**'s built-in **Transition**, used when no **Mix plan** is armed, for example when a **Track** lacks the analysis a phrase mix needs.

**Bass swap**:
Exchanging the low-frequency band between the two **Deck**s during a **Transition**, usually at a phrase change or the middle of the mix.

**Preload**:
Loading the next **Track** onto the idle **Deck** and arming its **Mix plan** or **Default fade** before it is due.
_Avoid_: pre-cue, cue

**Preload lock**:
The guard period before an armed **Transition** in which the preloaded next **Track** and its **Mix plan** cannot be removed, moved or replaced.

**Transition policy**:
The **Brain**'s rule for choosing and arming the **Mix plan** or **Default fade** for the next pair, separate from ordering.

## Ordering and energy

**Order mode**:
A named rule set that orders the **Pool** into the **Queue**. openDJ's six orders (Shuffle, BPM low to high, BPM high to low, Harmonic path, Smooth flow, Reverse) are the baselines; **Energy aware** is the mode the UI exposes.

**Energy aware**:
The **Order mode** that shapes the **Queue** along the **Energy arc**; the default and only order mode the UI offers.

**Artist rule**:
The rule that never schedules the same artist on consecutive **Track**s while another artist is available in the **Pool**, treats recent repeats as a soft penalty, and repeats only when the **Pool** leaves no choice.

**Energy arc**:
The target energy shape of a **Session**: warm-up, build, peak and cool-down, with smaller waves inside on long runs.
