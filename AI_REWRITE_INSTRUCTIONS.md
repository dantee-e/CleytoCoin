# AI_REWRITE_INSTRUCTIONS — Simplifying the AI-Written Code (post-`c2ade07`)

**Purpose:** this document is the complete, self-contained instruction set for rewriting everything the AI added after commit `c2ade07` ("claudio reestruturou os TransactionInput e Outputs"), with **readability as the only priority**. It is written so that an agent (or a human) can execute the rewrite without needing the prior analysis sessions.

**Status:** instructions only — no code has been changed yet.

---

## 1. The one rule that overrides everything else

> **The rewritten code must be easy to read, easy to explain, and easy to walk through in a thesis defense.**
> Speed, memory usage, line-count reduction, and elegance are all secondary.
> When in doubt, choose the version that is easier to *explain out loud*.

Concrete meaning:

- **Optimization is out of scope.** No caching, no batching, no clever data structures, no premature generalization, no "while we're here" performance work. If two implementations are both clear, prefer the shorter one; if one is clear and the other is fast, take the clear one.
- **Every file gets a doc comment** explaining what role it plays in the system, in plain language, referencing the thesis proposal's terms.
- **Follow the data flow.** A reader should be able to start at `main`/`run`, follow one request end-to-end, and never feel lost. Module boundaries exist to support this walk, not to mirror abstraction hierarchies.
- **Boring beats clever.** `match` over trait objects, structs over builders, explicit loops over iterator chains when the loop is clearer, plain functions over generics.

## 2. Scope

Rewrite target: the diff `c2ade07..HEAD` — five commits, +5,004/−188 lines in `src/`, +1,263 in `tests/`:

| Commit | Content |
|---|---|
| `c7538a2` | sync functions, `get_data` / `send` message plumbing |
| `d8d873d` | mining, block validation, conflict resolution, discovery, identity |
| `de02d77` | offline payments: DTSS/FROST, TEE wallet, deposits, resync |
| `9523f3c` | rustfmt (no semantics) |
| `b235ed7` | rename `add_block` → `add_block_unchecked` (no semantics) |

Everything **before** `c2ade07` is the hand-written baseline and is **not** part of the rewrite — see §5 for the narrow exceptions (integration seams).

Work happens on a dedicated branch (e.g. `readable-rewrite`) created from `HEAD`, in **tiny commits, each one individually reviewed and approved by the user before the next** (§6), plus a baseline branch from `c2ade07` (§2.1).

### 2.1 A second branch from the "claudio" commit

Before any rewrite work, create a second branch rooted at `c2ade07` itself (the "claudio reestruturou os TransactionInput e Outputs" commit):

```bash
git branch baseline-c2ade07 c2ade07
```

This branch preserves the exact state of the codebase at the start of the AI-written feature set — the hand-written baseline *plus* the restructured Input/Output types, but none of the five commits being rewritten. Its purposes:

- **Comparison baseline:** at every review gate, the rewritten phase can be diffed against `c2ade07` (via this branch) rather than against `HEAD`, so the review shows *baseline → rewritten* instead of *old AI code → new AI code*.
- **Wire-compat spot checks** (§11): run a pre-rewrite binary built from this branch against the rewritten one.
- **Escape hatch:** if a phase goes wrong, its work can be re-based or restarted from this point cleanly.

Additionally, the original commit's message ("claudio reestruturou os TransactionInput e Outputs") is misleading — it credits an unclear actor and hides its content ("restructuring TransactionInput and Outputs"). Rewording it would require `git rebase -i` with a reword, which changes the hash of `c2ade07` **and every descendant commit** on any branch containing it — a history rewrite that must not happen on `master` or on any branch others have based work on, and only with the user's explicit approval of the affected hashes. The default for this rewrite, which needs no history rewrite:

- the baseline branch (above) preserves `c2ade07` as-is, and
- the **first commit** on `readable-rewrite` is a marker commit titled `restructuring TransactionInput and Outputs (baseline: c2ade07)` so the rewrite branch's history reads correctly on its own.

If the user explicitly wants the original commit reworded on the rewrite branch as well, do it there (rebase on the branch only) after the user approves that the descendant hashes on `readable-rewrite` changing is acceptable — they change anyway during the rewrite, so the rewrite branch is the one place a reword is cheap.

## 3. What should be changed

### 3.1 Cluster A — the offline payment tree (~2,300 lines: `src/offline/*`, `src/dtss/mod.rs`)

New-code-only, clean seams, best test coverage (`tests/chain/offline_payments.rs`, 1,263 lines). Rewrite freely, target ~1,100–1,300 lines. Specific simplifications:

1. **One concept per file, file named after the concept.** The current tree (`tee.rs` 469, `resync.rs` 389, `local_chain.rs` 251, `wallet.rs` 162, `protocol.rs` 91, `authorization.rs` 77, `attestation.rs` 70, `serde_map.rs` 28) may be reorganized, merged, or split — whichever makes the *protocol walk* clearest. Suggested reading order to design for: *what is a TEE → what is a deposit → how do two wallets talk → what happens at resync*.
2. **The `tee.rs` protocol state machine should read like the proposal.** Each of the four protocol steps (request → offer → response → settlement) should be one clearly named function in clearly named structs. No `Vec<Outgoing>` plumbing, no state threaded through parameters that could be fields; but also no premature state machines — if a plain function with a `&mut self` expresses it, use that.
3. **`resync.rs` recursion:** keep the algorithm (it is verified by tests), but restructure so the *walk through one wallet's history* is a straight-line function; the recursion over other wallets' histories should be visibly a separate, small helper with its depth limit explained in a comment.
4. **`dtss/mod.rs` (FROST wrapper):** this one is already close to ideal — thin, one function per protocol step. Mostly leave it; its job is to keep FROST types out of the rest of the codebase. Only touch it if names/types leak FROST internals into callers.

### 3.2 Cluster B — `src/node/dtss.rs` (744 lines → ~350–400)

The biggest single file; the least tested in isolation. Steps:

1. **First add characterization tests** (new file, e.g. `tests/node/dtss_messages.rs`) covering: DKG happy path (3 peers), a late-joining peer receiving replayed messages, a deposit sign request, and rejection cases. These are *safety tests for the rewrite*, and they are permanent additions — write them before changing anything.
2. Then rewrite: the four message kinds (`DkgRound1`, `DkgRound2`, `SignRequest`, `SignShare`) currently each spread across handle/respond/bookkeep functions with `Vec<Outgoing>` threading. Restructure to: **one `match` over the message enum in one function per message kind**, returning "actions to take" in a single simple form (a list of `(peer, message)` pairs is fine). State bookkeeping lives in the `NodeState`-adjacent struct with fields named after the protocol concepts.
3. The "replay pending messages after every chain update" mechanism should be one short, well-commented function — it is currently scattered across bookkeeping.

### 3.3 Cluster C — consensus/P2P integration (~800 touched lines in existing files)

Lower win, higher care. The *rules* are correct and verified; only their *presentation* may change:

1. `chain/mod.rs`: `apply_offline_data`, validation order, and every rule must keep semantics exactly (§4). Presentation-only cleanups: reorder functions in walk-through order (validate → apply rules → apply offline data), one-line rule comments above each check.
2. `node/mod.rs`, `endpoints.rs`, `process_new.rs`, `check_exists.rs`: the message-dispatch and endpoint registration code may be flattened into a simple, obvious `match (method, path)` router. Delete defensive re-wrapping and duplicated plumbing where it adds no clarity.
3. `miner.rs` (79) and `sync.rs` (129) are already close to right-sized — touch only names, comments, and obvious dead weight.
4. `discovery.rs` and `identity.rs`: leave essentially as-is.

## 4. What must NOT change

These are hard constraints, in priority order:

1. **Validation semantics.** Every rule in `Chain::validate_block` / `validate_transaction_in` / the offline state machine must accept exactly what it accepts today and reject exactly what it rejects today. The existing test suite is the executable specification of this — it must pass **unmodified in its assertions** (§5).
2. **Crypto.** No change to algorithms, key formats, serialization of signed material, or the FROST parameters. `9523f3c`-level formatting only.
3. **The P2P wire format (`Message` enum and its JSON)** stays byte-compatible **by default**. If a specific message shape actively hurts readability, propose the change at a review gate and let the user decide — do not break compatibility unilaterally. Same for `Chain`'s serialized form (`OfflineState` fields): compat by default, decision point at review.
4. **Hand-written baseline files** (pre-`c2ade07`): `transaction.rs`, `utxo.rs`, `wallet_pk.rs`, `wallet.rs`, `ordered_vector.rs`, `configs.rs`, `data.rs`, `logger.rs`, `methods.rs` are off-limits except for the enumerated seams in §3.3 and mechanical updates forced by the new code (imports, constructors).
5. **The public API used by the binaries and tests** (`Message` variants, `Chain` methods, `OfflineState` hooks, `NodeState` methods) may be *reorganized internally* but any rename must be done in a dedicated, single-purpose commit so it is reviewable in isolation.
6. **The test suite (§5).**

## 5. Tests policy

Keep the existing ~1,263 test lines **as-is by default**. They are the safety net that makes this rewrite safe and the executable proof that semantics did not drift.

The only acceptable reason to modify a test is that its *structure* explicitly conflicts with the top priorities — i.e.:

- a test that can only be understood by reverse-engineering implementation details that no longer exist (e.g. it pokes private internals that were restructured); in that case rewrite the test to assert the **same behavior** through the public API;
- a test helper that duplicates half of production code for no explanatory value — simplify the helper, not the assertion;
- dead tests (assert things that no longer exist as features) — delete, and say so in the commit message and at the review gate.

Never: weaken an assertion, skip a case, or merge tests to reduce count. If a rewrite makes a test awkward, that is a signal about the rewrite, not the test — revisit the code first.

New tests added by this rewrite (e.g. Cluster B characterization tests) should themselves follow §1: one scenario per test, a name that reads as a sentence, no shared mutable fixtures where a simple constructor function will do.

## 6. Commit and review discipline

1. **Branch:** create `readable-rewrite` from `HEAD` before any change. Never rewrite in place on the current branch.
2. **Tiny commits, one idea each.** Examples of correct commit size: "extract offline state machine into offline/history.rs", "rename `DhtState.pending` to `pending_signatures`", "flatten message dispatch in endpoints.rs". A commit must be explainable in one sentence, and its diff should be reviewable in one sitting. Target: no commit exceeds ~300 changed lines; if it must, split it.
3. **Every commit:** `cargo test` green + `cargo fmt` applied + `TECHNICAL_DESIGN.md` updated **in the same commit** as the change it documents (§7).
4. **Review gates — stage first, commit only after approval, for EVERY change.** There is no "batch of commits then review": each tiny change is itself a gate. For each change: run the checks (item 3), `git add` everything it touched, and present to the user — the commit's one-sentence explanation, its full (staged) diff, the updated `TECHNICAL_DESIGN.md` diff, and any decision points (wire-format changes proposed, tests modified, anything deleted). **Only run `git commit` after the user explicitly approves the gate** — the user wants to see the uncommitted, staged changes in the IDE before they become history. Continue to the next change only after approval. The phases below describe the *intended sequence* of commits, not review boundaries:

   | Phase | Content |
   |---|---|
   | 0 | Branch + characterization tests for `node/dtss.rs` (no production changes) — each test its own commit |
   | 1 | Cluster A: offline tree rewrite — one commit per structural change |
   | 2 | Cluster B: `node/dtss.rs` rewrite — one commit per structural change |
   | 3 | Cluster C: consensus/P2P integration cleanup — one commit per structural change |
   | 4 | Final: `cargo fmt`, full `cargo test`, doc sweep, wire-compat spot check against a pre-rewrite binary — one commit each |
5. **Bail-out:** every commit (and therefore every phase) ends in a state where the branch builds and tests pass. If a change cannot reach that state, stop and report instead of stacking workarounds.

## 7. Documentation duty: `TECHNICAL_DESIGN.md`

`TECHNICAL_DESIGN.md` is the living description of the system and **must always match the code on the branch tip**. Rules:

- Update it **in the same commit** as the production change it describes — never in a later "docs pass" commit, never ahead of the code.
- When a module's structure changes, rewrite the corresponding subsection (§2 module map, §3 cluster sections, code excerpts) rather than patching sentences; stale prose is worse than missing prose.
- Keep its existing conventions: one-line role statements per file, walk-through-oriented section order, plain language.
- At each review gate, include the doc's diff as part of the presented material so the user can check that documentation and code agree.

## 8. Non-goals (explicit)

- No performance work of any kind (no caching, no allocation tuning, no async restructuring).
- No new features, no protocol changes, no security hardening beyond what readability itself yields (clearer code, fewer places for bugs to hide).
- No dependency additions or removals — the current dependency set stays.
- No touching the pre-`c2ade07` baseline beyond §3.3's enumerated seams.
- No drive-by fixes of issues documented in `REVIEW.md` / `GAPS_AND_VULNERABILITIES.md` — those are recorded, not in scope. If a rewrite *forces* a decision on one (e.g. a wire-format change would incidentally close a gap), surface it at the review gate as a question, don't bundle it.

## 9. Acceptance criteria (how we know it's done)

1. `cargo test` fully green on the branch, with the original test assertions intact (§5).
2. `cargo fmt --check` clean.
3. Every file in the rewritten area has a module-level doc comment stating its role; total src lines in the rewritten area reduced toward ~2,600–3,100 (indicative, not a goal in itself).
4. `TECHNICAL_DESIGN.md` matches the branch tip and reads as a coherent walk-through (checked at every gate, not just the last).
5. The user has reviewed and approved **every commit** (each commit is a review gate, §6).
6. Wire-compat spot check passes (old binary ↔ new binary exchange blocks/messages, §11) — or the user has explicitly accepted the incompatibility at a gate.
7. A manual end-to-end run works (§11): two rewritten nodes plus one baseline node mine, exchange blocks, and settle a deposit end-to-end.

## 10. Session continuity: `REWRITE_PROGRESS.md`

This rewrite will span many sessions (one gate per commit), and each new session may start without the previous one's context. Therefore:

- Maintain a short file `REWRITE_PROGRESS.md` in the repo root, updated **in every commit**: a checklist of the phases (§6 table), the current step ("Phase 1, commit 3/6: extract offline history"), the last approved commit hash, and open decision points.
- Every session begins by reading this file (plus this document and `TECHNICAL_DESIGN.md`); every gate presentation includes its current content.
- When the rewrite is complete and merged, delete the file in the final commit.

## 11. Concrete verification procedures

Commands and checks referenced by the gates, so every session runs them identically:

```bash
# after every change, before committing:
cargo test                # full suite, must be green
cargo fmt                 # applied (rustfmt.toml exists at repo root)

# at final gate (§9):
cargo fmt --check
```

**Wire-compat spot check** (gates where the `Message` enum or `Chain` serialization was touched):

1. From the `baseline-c2ade07` branch (§2.1), build the baseline binary: `git worktree add ../baseline-check baseline-c2ade07 && cargo build --release` there.
2. Run one baseline node and one rewritten node (different ports), point them at the same `discovery` instance, and confirm: they discover each other, exchange blocks, and a transaction submitted to one is mined by the other.
3. Repeat with two rewritten nodes for the offline path: deposit → offline payment → resync (the `tests/chain/offline_payments.rs` scenario, executed by hand or by the existing integration test pointed at the two binaries).

**Rejection protocol at a gate:** if the user rejects a change that was only staged (the default now), discard or fix the staged work directly — nothing was committed, so there is no history to repair. If the user rejects a change that was already committed (e.g. a problem found one gate later), do not amend-forward: `git revert` the rejected commit (or, if it was the first commit of a step, `git reset --hard` to the last approved commit — allowed here because the branch is private and unreferenced elsewhere), fix per feedback, and present again. Nothing is pushed to shared branches during the rewrite; all work stays on `readable-rewrite`.

## 12. How the rewrite lands

Decision point for the **final gate** — the default proposal, not yet agreed:

- `readable-rewrite` is merged into `master` with a **merge commit** (preserves the per-commit review history the user approved), `baseline-c2ade07` is kept, `readable-rewrite` deleted after merge.
- The pre-rewrite `HEAD` branch (`master`'s old tip) remains reachable via the merge, so any post-hoc comparison is possible.
- Alternatives (squash-merge, keeping both branches long-term) are presented at the final gate for the user to choose.

## 13. Style anchors (readability rules for the code itself)

In addition to §1's principles, these concrete rules apply to all new/rewritten code:

- **No new `unwrap()` / `expect()` / `panic!()` outside tests**, except where the pre-existing baseline uses them for genuinely impossible states; use the existing `error_handling` module (`CleytonError` variants) instead. Errors should be propagated, never swallowed.
- **Naming follows the thesis proposal's vocabulary** so the code and the text of the thesis use the same words: `mempool` (not transaction pool, if renamed — rename only via a dedicated commit, §4.5), `peer`, `block validation`, `offline payment`, `resync`, `snapshot`, `DTSS`, `TEE`. Do not invent synonyms for established terms.
- **Functions do one thing and are named after it**; if a function needs a paragraph comment to explain *what* it does (as opposed to *why* it exists), it should be split or renamed until the name suffices.
- **Comments explain why, not what** — with the exception of the consensus rules in `chain/mod.rs`, where each rule gets a one-line "what" comment citing its purpose (§3.3).
- **No speculative flexibility**: no generic parameters, trait abstractions, or configuration options that have exactly one implementation or one value today. Boring, concrete, direct.
