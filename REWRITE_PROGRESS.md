# REWRITE_PROGRESS

Progress tracker for the readability rewrite described in
`AI_REWRITE_INSTRUCTIONS.md`. Updated in every commit. Deleted in the
final commit once the rewrite is merged.

## Current step

**Phase 0, commit 1/4: DTSS happy-path characterization test.**

- Branch: `readable-rewrite`
- Comparison baseline: `baseline-c2ade07` (points at `c2ade07`)
- Phase 0 = characterization tests for `src/node/dtss.rs` in
  `tests/node/dtss_messages.rs`, no production changes, one scenario per commit:
  1. DKG happy path (3 peers) — done
  2. late-joining peer receiving replayed messages — next
  3. deposit sign request
  4. rejection cases

## Last approved commit

- `a9648fa` — add REWRITE_PROGRESS.md session-continuity tracker
  (stage setup: marker commit `2cf07de` + this file, both approved)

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
