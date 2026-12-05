# REWRITE_PROGRESS

Progress tracker for the readability rewrite described in
`AI_REWRITE_INSTRUCTIONS.md`. Updated in every commit. Deleted in the
final commit once the rewrite is merged.

## Current step

**Phase 0, commit 4/5: rejection cases (mock-based) characterization tests.**

- Branch: `readable-rewrite`
- Comparison baseline: `baseline-c2ade07` (points at `c2ade07`)
- Phase 0 = characterization tests for `src/node/dtss.rs` in
  `tests/node/dtss_messages.rs`, no production changes, one scenario per commit:
  1. DKG happy path (3 peers) — done (5fd993b)
  2. late-joining peer receiving replayed messages — done (51aef91)
  3. deposit sign request — done
  4. rejection cases — mock-based refusals done; the sign-share
     refusals (no prior commitments, wrong message in the signing
     package) go in the next commit, which needs a deposit the
     coordinator can't authorize
- Interlude, approved: 9230bcd deleted the /submit-transaction
  endpoint (fully substituted by /messages)

## Last approved commit

- `c9c2326` — characterize the network authorizing a deposit
- `9230bcd` — delete the /submit-transaction endpoint
- `5fd993b` — characterize the DKG happy path between three nodes
- before it (stage setup, approved): `a9648fa` REWRITE_PROGRESS.md,
  `2cf07de` marker commit

## Phase checklist

| Phase | Content | Status |
|---|---|---|
| 0 | Characterization tests for `src/node/dtss.rs` (no production changes), one scenario per commit | pending |
| 1 | Cluster A: offline tree rewrite (`src/offline/*`, `src/dtss/mod.rs`), one structural change per commit | pending |
| 2 | Cluster B: `src/node/dtss.rs` rewrite, one structural change per commit | pending |
| 3 | Cluster C: consensus/P2P integration cleanup, one structural change per commit | pending |
| 4 | Final: fmt check, full test run, doc sweep, wire-compat spot check vs `baseline-c2ade07` | pending |

## Open decision points

- None. Known flakiness seen once (not reproduced in 8+ runs since):
  `configs.rs`'s `servers_running.json` registry has no file locking,
  so concurrent node starts/kills can corrupt it and panic a test.
  Pre-existing infrastructure issue (also exposed by the
  `node_network` tests), not touched by the rewrite. (Wire-format changes, test modifications, deletions — none
  proposed so far; each will be surfaced at its review gate.)

## Verification commands (run identically every session)

```bash
cargo test   # must be green before every commit
cargo fmt     # applied before every commit
```
