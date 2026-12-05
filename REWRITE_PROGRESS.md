# REWRITE_PROGRESS

Progress tracker for the readability rewrite described in
`AI_REWRITE_INSTRUCTIONS.md`. Updated in every commit. Deleted in the
final commit once the rewrite is merged.

## Current step

**Phase 1, commit 2: move the chain-side offline state out of resync.rs into state.rs.**

`OfflineState` (frozen coins, deposits, CVRs, settled/disputed/resynced_theta) and
`OfflineBlockData` were the whole chain-side state, living in a file named after
the resync procedure. They now live in `state.rs`; `resync.rs` keeps only the
`ResyncRecord` and the settlement walk (`settle_resync`/`settle_chain`/
`settle_transaction`). Pure move: no logic changed.

- Branch: `readable-rewrite`
- Comparison baseline: `baseline-c2ade07` (points at `c2ade07`)
- Phase 0 = characterization tests for `src/node/dtss.rs` in
  `tests/node/dtss_messages.rs`, no production changes, one scenario per commit:
  1. DKG happy path (3 peers) — done (5fd993b)
  2. late-joining peer receiving replayed messages — done (51aef91)
  3. deposit sign request — done (c9c2326)
  4. rejection cases — done: mock-based refusals (2154dcf) and the
     sign-share refusals of the last commit (a holder of the CAR
     refuses another message and a share request without
     commitments; scenario: the third holder goes offline, so the
     coordinators can never reach the threshold)
- Interlude, approved: 9230bcd deleted the /submit-transaction
  endpoint (fully substituted by /messages)

## Last approved commit

- `4e65ec8` — extract the offline ledger into its own file (Phase 1, commit 1)

### Phase 1 — Cluster A: the offline tree (src/offline/*, src/dtss/mod.rs)

Planned structural commits, one per gate:
1. extract `OfflineLedger` from `local_chain.rs` into `ledger.rs` — done (4e65ec8)
2. move `OfflineState` + `OfflineBlockData` out of `resync.rs` into `state.rs` — this commit
3. restructure the settlement walk of `resync.rs` (straight-line history,
   small recursive helper, depth limit explained)
4. simplify the TEE's protocol steps (`tee.rs`): split `check_offer` into one
   named check per rule, remove the double-apply of `import_deposit`, extract
   coin selection from `create_payment`
5. reduce `wallet.rs` delegation boilerplate; doc/reading-order sweep of the
   tree (`dtss/mod.rs` stays as-is per §3.1)

## Phase checklist

| Phase | Content | Status |
|---|---|---|
| 0 | Characterization tests for `src/node/dtss.rs` (no production changes), one scenario per commit | done |
| 1 | Cluster A: offline tree rewrite (`src/offline/*`, `src/dtss/mod.rs`), one structural change per commit | in progress (commit 2) |
| 2 | Cluster B: `src/node/dtss.rs` rewrite, one structural change per commit | pending |
| 3 | Cluster C: consensus/P2P integration cleanup, one structural change per commit | pending |
| 4 | Final: fmt check, full test run, doc sweep, wire-compat spot check vs `baseline-c2ade07` | pending |

## Open decision points

- None. Known flakiness (pre-existing infrastructure, seen once
  each, not reproduced since; NOT touched by the rewrite):
  - `configs.rs`'s `servers_running.json` registry has no file
    locking, so concurrent node starts/kills can corrupt it and
    panic a test.
  - `tests/node/requests.rs` (main) binds port 9473 and hammers the
    node with threads; it failed once in a full-suite run. (Wire-format changes, test modifications, deletions — none
  proposed so far; each will be surfaced at its review gate.)

## Verification commands (run identically every session)

```bash
cargo test   # must be green before every commit
cargo fmt     # applied before every commit
```
