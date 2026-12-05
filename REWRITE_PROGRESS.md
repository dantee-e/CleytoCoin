# REWRITE_PROGRESS

Progress tracker for the readability rewrite described in
`AI_REWRITE_INSTRUCTIONS.md`. Updated in every commit. Deleted in the
final commit once the rewrite is merged.

## Current step

**Stage setup complete — waiting for approval before Phase 0.**

- Branch: `readable-rewrite` (from `finish-implementation` tip, `7029c80`)
- Comparison baseline: `baseline-c2ade07` (points at `c2ade07`)
- Baseline `cargo test`: 60 passed, 1 ignored, 0 failed (verified before first commit)

## Last approved commit

- None yet. Stage-setup commits (below) awaiting review:
  - `ab0b639` — marker commit "restructuring TransactionInput and Outputs (baseline: c2ade07)"

## Phase checklist

| Phase | Content | Status |
|---|---|---|
| 0 | Characterization tests for `src/node/dtss.rs` (no production changes), one scenario per commit | pending |
| 1 | Cluster A: offline tree rewrite (`src/offline/*`, `src/dtss/mod.rs`), one structural change per commit | pending |
| 2 | Cluster B: `src/node/dtss.rs` rewrite, one structural change per commit | pending |
| 3 | Cluster C: consensus/P2P integration cleanup, one structural change per commit | pending |
| 4 | Final: fmt check, full test run, doc sweep, wire-compat spot check vs `baseline-c2ade07` | pending |

## Open decision points

- None. (Wire-format changes, test modifications, deletions — none
  proposed so far; each will be surfaced at its review gate.)

## Verification commands (run identically every session)

```bash
cargo test   # must be green before every commit
cargo fmt     # applied before every commit
```
