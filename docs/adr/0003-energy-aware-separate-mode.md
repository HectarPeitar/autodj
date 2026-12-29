# Energy shaping is its own order mode

Energy-aware set shaping is a separate order mode, **Energy aware** (the default), rather than a cost layered onto openDJ's existing orders. openDJ's six orders stay untouched as baselines so the Brain's output can be compared against openDJ fixtures and the experiment can be switched off; later combination modes can build on both. Energy aware uses openDJ's fixed 1–10 energy rating, not pool-relative ranking, and shapes an Energy arc with waves on long runs.

**Considered Options**
- Adding an energy term to every existing order mode
- Pool-relative energy ranking so small calm pools spread across 1–10
- Fixed openDJ energy rating (chosen)

**Consequences**
- Baseline order modes must reproduce openDJ's fixtures exactly.
- Pools whose fixed ratings are narrow cannot reach a 1–10 target; the Brain uses the available ratings and logs the result.
