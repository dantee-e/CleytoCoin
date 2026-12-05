# CleytoCoin — Complete Development Process Analysis

**Scope:** all 103 commits on `finish-implementation` (and its precursors `master`, `implement-mining`, `messages`), from the first commit on **2025-03-13** to **2026-10-20** — ~19 months of history.
**Method:** full `git log` / `--numstat` analysis, per-author and per-phase aggregation, LOC growth curve, analysis of commit messages, reverts, hygiene accidents and helper artifacts.

---

## 1. Executive summary

- **103 commits, 3 authors** (2 effective developers + 1 early contributor), net history of **+26,233 / −10,099 lines**. Final state: ~9,800 lines of `src/`, ~2,300 lines of tests (12,088 total, an 137× growth from the 88-line first commit).
- Development proceeded in **7 recognizable phases**, driven by bursts of intense work (up to 34 commits/month) separated by long gaps — including one **8-month hiatus** (Sep 2025 → May 2026).
- The project shows a **clear productivity regime change in October 2026**, coinciding with AI-assisted development: the largest code-producing days in the entire history are the last sessions (≈8,700 lines added on 2026-10-18 alone; 6,378 → 12,088 lines in two days after a month of near-stall).
- Process artifacts in the history reveal **typical solo-project discipline costs**: accidental commits of private keys, IDE folders, Windows-shell debris, empty-message commits ("a", "aiai", "sei la", "fds"), one revert episode ("all fucked" → revert → AI-assisted recovery), and duplicated re-commits.
- Despite that, the trajectory is **genuinely incremental and feature-correct**: the same consensus concepts (chain, transaction, block, UTXO, wallet) appear in the first week and were progressively refined — never redesigned from scratch.

---

## 2. Quantitative overview

### 2.1 Authors

| Author | Commits | Lines added | Lines deleted | Active period |
|---|---|---|---|---|
| Dante Ramacciotti (`dante.ramacciotti@uni-jena.de`) | 45 | +18,719 | −7,410 | Jun 2025 → Oct 2026 (main implementer) |
| `dantee-e` (gmail, incl. one 10-letter-typo variant address) | 42 | +7,263 | −2,568 | Mar–Apr 2025, then merged identity |
| `guhkadoo` (Gustavo) | 16 | +251 | −121 | 13–19 Mar 2025 only |

Observations:

- The three e-mail identities used by Dante (`ramacciotti.dante@gmail.com`, `ramacciottidante@gmail.com` — a typo address, a GitHub noreply) fragment the history; for thesis metrics they should be merged with a `.mailmap`.
- `guhkadoo` appears only in the first week: he essentially built the repo scaffolding together with Dante — README, library-crate conversion, the first integration tests, unit tests for wallet/transaction, module reordering, and cleanup commits (removing unused `use` statements). After 19 March 2025 he never commits again; the project becomes a single-developer effort.

### 2.2 Temporal patterns

- **Commit hours** (local time): peaks at 11h (14 commits) and 17h (16 commits); 60% of commits fall between 11h and 18h. Late-night commits (23h–01h) are rare (7).
- **Weekdays:** Wednesday 28, Thursday 17, Friday 17, Tuesday 16, Monday 16, **Saturday 7, Sunday 2** — a clear weekday rhythm; the project was consistently worked on during "office-style" hours, not only at night. (One late-night marker sits in the very first commit message itself: "9cccbc0 chain implemented" at 02:41.)
- **Hiatuses:** 60-day gap (Jun–Aug 2025), 20-day gap (Aug 2025), 33-day gap (Jul–Aug 2026), 26-day gap (Sep 2026), and the outlier **247-day gap (2025-09-15 → 2026-05-20)** right after coin-selection was "finished". The project therefore had three separated "sprint seasons".

### 2.3 Code growth curve (Rust LOC, `src/` + `tests/`)

| Date | Commit | LOC | Milestone |
|---|---|---|---|
| 2025-03-13 | `d7c583e` First commit | 88 | skeleton: block/transaction/wallet |
| 2025-03-15 | `9cccbc0` chain implemented | 406 | full in-memory chain |
| 2025-04-05 | `b5d8d50` test for lots of threads | 1,113 | custom HTTP server + thread pool |
| 2025-05-19 | `f066a9a` Formatted | 1,969 | logger, UI, routing refactor |
| 2025-09-15 | `a4ba639` Finished coin selection | 3,693 | UTXO model + B&B coin selection |
| 2026-06-18 | `ab66e69` Send message functions | 4,983 | node P2P message protocol |
| 2026-07-03 | `27fe7d5` Adding tests to the server | 5,387 | +293 lines of *tests* in one commit |
| 2026-10-05 | `c2ade07` claudio reestruturou… | 6,160 | AI-assisted I/O restructure |
| 2026-10-18 | `de02d77` Offline payment system | 11,680 | +5,300 lines in 2 days |
| 2026-10-20 | `b235ed7` (HEAD) | 12,088 | final |

The curve is step-shaped: long plateaus interrupted by vertical jumps, typical of burst-style solo development — the last two of which are AI-generated.

---

## 3. Phase-by-phase narrative

### Phase 0 — Bootstrap and core crypto (2025-03-13 → 03-19; 26 commits)

- The very first commit (`d7c583e`, 193 lines) already contains the four conceptual pillars — `block.rs`, `transaction.rs`, `wallet.rs` — so the architecture was designed up front, not accreted.
- The next 48 hours show classic first-contact friction with crypto APIs: commit messages read like a debugging log — *"Signature couldn't be verified"*, *"agora compila mas nao funfa"* ("now it compiles but doesn't work"), *"verificacao funcionando"* ("verification working").
- The original implementation (`31e5ed9`, +871 lines) apparently contained its own signature/hash scaffolding ("HashedData"), which the very next commit set out to remove — an early sign of the project's habit of replacing bespoke machinery with standard crates.
- `guhkadoo`'s commits in the same window formalize the repo: library-crate layout, `tests/` with integration tests, changing `edition = 2025` → the (then-unreleased) 2024 edition two commits later, deleting `main.rs`.
- **First chain (`9cccbc0`, 02:41, same night)**: block, chain append, genesis — 3 days in, the core data model existed and survived essentially intact to HEAD (same file names, same block/transaction/wallet/utxo decomposition).

### Phase 1 — Mining and hand-rolled networking (2025-03-25 → 04-10; 20 commits)

- PoW mining added (`3fe31e6`), then a **custom HTTP server on raw TCP** (`dc1194f`: "The basis of the http protocol implemented, all that's left to do is everything"). The commit-message humor is a recurring feature of the history.
- A hand-written **thread pool** (`thread_pool.rs`, 105 lines) that the author himself immediately doubts: *"thread_pool not working, we should just switch to one already implemented"* — later deleted (replaced by `std::thread` usage) in `36595a0`. A candid case of build-vs-buy being self-corrected within days.
- The HTTP request model was redesigned *"AGAIN"* ('`Changed AGAIN the HTTPRequest object (Method is now enum …) makes invalid states unrepresentable`') — a genuinely good Rust move (typed method enum), reached after visible churn.
- **Crypto migration** (`36595a0`): from `rsa` crate to `openssl` (Ed25519/P256 signatures, `Hasher` API) with 296 lock-file changes — the single largest dependency shift of 2025 and the point where consensus-code signatures become consistent.
- First commit from a different machine (`fef2d8f` "last commit in this pc") and `.idea/` committed by accident, only git-ignored 18 days later — in duplicate (`95fd0cd`, `6da4234` identical commit messages).

### Phase 2 — Instrumentation and ergonomics (2025-04-28 → 06-06; 9 commits)

- Terminal UI for the node (`ratatui`), a scrolling logger, static HTML responses (`index.html`, error/500 pages), timestamped log lines.
- A distinctive refactor: endpoint routing rewritten around **currying** (`e137dd9` "working version of currying", refined in `567ad0c` to `&str`) — the author experimenting with functional composition where a table or trait would be idiomatic; it survived, and the later `send/process` split grew out of it.
- `bbcd65c` (*"Now the endpoints can manipulate the node state (Maybe insecure but I don't think so)"*) is a process-red flag worth quoting in a thesis: shared mutable state made reachable from HTTP endpoints, acknowledged in the commit itself. (It was later contained: request handling now passes a locked state explicitly.)

### Phase 3 — Correct numeric types, persistence, UTXO, coin selection (2025-08-06 → 09-15; 11 commits)

- **Floats → integers for coin values** (`32e2ac9`) — a monetary-correctness fix arriving 5 months into the project; the diff touches every file uniformly (a mechanical rename wave).
- A filler-junk episode: an empty-name file `\` (a Windows redirection accident) committed inside `bec6a2e` and deleted in `e797893`; **private PEM keys committed at repo root** in `bec6a2e`, shuffled into `wallets/` and duplicated everywhere by later commits, root copies removed only in `5f4c5ce` (2026-08-18). A `backup_get_utxos` file (278 lines of dead code) was committed in `942903d` and deleted two commits later.
- The **UTXO model** (`c83a311`) and **coin selection** (`45b76c4` "fucking coin selection", `942903d` branch-and-bound, `a4ba639` cleanup) show a focused 12-day research-style effort — the most "paper-like" work of 2025, also the most reverted-to-plateau: the gap of 247 days follows immediately.

### Phase 4 — Resumption: multi-node, config, persistence (2026-05-20 → 06-16; 8 commits)

- The 2026 reopening picks up exactly at the TODO list (`36973c8` "Proximo passo deve ser implementar o sistema de dados" — *next step: the data system*).
- `f4e104f`: multiple nodes running concurrently from one binary + a structured error-handling layer (`error_handling/`) is born — the first real architectural debt repayment since April.
- Chain persistence via `node/data.rs` (`4bdb02d`, `26cb67c` "Persist quase pronto" — *persistence almost done*).

### Phase 5 — The node protocol (2026-06-16 → 08-06; 6 commits)

- Structured P2P messages (`46e7832`), message processing (`b03a1b4`), send helpers (`ab66e69`), receiving transactions (`d2cf07d`); the monolithic 594-line `resolve_requests.rs` (itself a 2025 refactor) is split into `endpoints/`, `messages/process/…`, `messages/send/…` — a second, deeper moduleization of the same area.
- `27fe7d5` adds a 225-line server test plus mock stream infrastructure — the testing *style* of the AI era (fixture builders, `Network` guards) debuts here by hand.

### Phase 6 — Input/output re-architecture and the crisis (2026-08-17 → 10-05; 6 commits)

- Dialogue-style commits: `1b52f45` *"Vo ve um gonocio rapidao"* (slang: "I'll fix this thing quickly"), then `5d3a09b` *"aiai"*, `e0ed2a7` *"a"* — the empty-message commits cluster exactly in this difficult refactor of `TransactionInput`/`TransactionOutput`.
- **The UTXO refactor failed twice**: `7d22952` (attempt), `bd249e9` *"desfazendo mudanca de TransactionInputs e Outputs"* (reverted), `fb7f6fe` *"all fucked"*, then `c2ade07` *"claudio reestruturou os TransactionInput e Outputs"* (+1,394/−1,057, 33 files, in 44 minutes) — commit 44 minutes after "all fucked", at restructure scale far beyond a solo afternoon, and the only commit in the history naming "claudio" (read: the Claude assistant). This is a textbook **AI-recovery episode**: a stuck refactor resolved by delegating it wholesale to an assistant.

### Phase 7 — Conclusion sprint with AI acceleration (2026-10-09 → 10-20; 6 commits, incl. the reviewed last 4)

- `c7538a2` sync functions (by hand), then the two AI mega-commits of 2026-10-18 — 30 minutes apart between message timestamps but ~8,700 net lines: `d8d873d` (mining, validation, conflict resolution, discovery) and `de02d77` (offline payments, FROST DTSS, TEE simulation, resync — 31 new files).
- Message style flips at this point to long, conventional-commit-like English summaries and disciplined scope separation; `9523f3c` is a pure formatting pass and `b235ed7` a pure rename with a mechanical, all-affected-files diff (plus one out-of-scope file: `proposta.pdf`, the thesis proposal itself).
- The AI code inherited the pre-existing architecture faithfully (same `chain/block/transaction/utxo/wallet` decomposition, reuses `error_handling`), which is why the earlier phases' structure remained load-bearing.

---

## 4. Process-level findings

### 4.1 What the history shows working well

1. **Architecture-first, architecture-stable.** The file decomposition of 13 March 2025 (chain/block, chain/transaction, chain/wallet) is still the decomposition at HEAD. Refactors reorganized *inside* concepts rather than across them, which is why the AI phase could slot in cleanly.
2. **Honest, self-documenting struggles.** Messages like *"not working, we should just switch to one already implemented"* and *"Maybe insecure but I don't think so"* record design reasoning in the VCS itself — valuable thesis evidence but also a discipline cost (design rationale not captured anywhere durable except commit log).
3. **Testing culture present from week 1** (integration tests by the second author) and reinforced at every stability point; the final test suite (61 tests, adversarial offline-payment cases, network fixture guards) is the best-tested part of the codebase.
4. **Consistent self-correction of over-engineering.** Hand-rolled thread pool → deleted; bespoke `HashedData` → removed; float money → integers; monolithic request router → split twice. Each correction is visible in history.

### 4.2 Costs and risks visible in the process

1. **VCS hygiene accidents.** `<root>/private.pem` and `public.pem` committed (2025-08-28) and only removed 12 months later; IDE folder committed then duplicated-ignored; Windows `\\` junk file; `backup_get_utxos` dead-code backup committed; runtime artifacts (`.cleyto_coin/last_block`, `.config/...`, `output`) committed and touched repeatedly; repeated manual key-shuffle commits (wallet PEMs re-modified in 9 commits). Keys were local test-wallet material, but the *pattern* is what a thesis should flag.
2. **Commit granularity anti-patterns.** 15 of 103 commits contain ≥500 added lines; the largest (`bec6a2e`, +1,346) bundles feature + keys + junk + README. Conversely 7 commits are merge-only or whitespace-only. Reviewable-commit discipline was never applied (no PRs visible; history is direct branch commits).
3. **The late-August 2026 near-stall resolved by AI.** Between `7d22952` (28 Sep) and the AI commits, progress on the same subsystem (UTXO validation) went hand-fail-revert-hand-fail-AI. Net effect was positive (tests pass, sound code), but the two mega-commits reduced bisectability: any post-October regression cannot be narrowed below ~5,300-line steps without new tests.
4. **Dependency expansion.** `Cargo.toml` grows from 4 dependencies to 34+, including both `tokio` and `async-std` — two async runtimes coexisting, with `async_std::task::block_on` used to bridge (a known smell; harmless at this scale but worth noting).
5. **Metric distortion from identity fragmentation.** Any per-author thesis statistic without a `.mailmap` will split Dante across 3–4 identities and count the AI-generated commits as his — the attribution question is itself a thesis-worthy discussion point.

### 4.3 The AI-assistance arc (for the thesis discussion)

- Earliest trace: `c2ade07` (2026-10-05) explicitly credits "claudio". The last four commits (2026-10-20, per the prior code review) are confirmed AI-authorship of the *critical* features: PoW validation, DKG-based threshold signatures (FROST), TEE simulation.
- Observable style shift is measurable: pre-AI median commit ≈ 80 added lines with colloquial PT/EN mixture; AI commits average ~1,000+ lines, formal English, thorough doc-comments (each module's protocol rationale is written in its `//!` header), and no junk files.
- Quality outcome (from the code review in this project): the AI contribution passed all 61 tests, contained no consensus-invalid logic, and its notable issues (no PoW-work accounting, "sealing" that doesn't seal) mirror simplifications a human reviewer would also accept at prototype level. The cost is **reviewability/bisectability** and the disappearance of the struggle-log that makes the rest of the history analytically rich.

---

## 5. Timeline summary (commits per month)

```
2025-03 ██████████████████████████████████ 34   (bootstrap, chain, mining)
2025-04 ██████████████████████             22   (HTTP server, thread pool, openssl)
2025-05 ██                                  2   (formatting, currying)
2025-06 ████                                4   (endpoint state access)
2025-08 ████████                           8   (ints, persistence, wallets)
2025-09 ████                                4   (UTXO, coin selection) → 8-month stall
2026-05 ███                                 3   (multi-node, configs)
2026-06 ███████                             7   (persistence, messages)
2026-07 ██                                  2   (receive txs, server tests)
2026-08 ███████                             7   (DB system start, I/O restructure, "a")
2026-09 ██                                  2   (utxo check attempt)
2026-10 ████████                            8   (AI recovery + offline system + finish)
```

---

## 6. Appendix — phases mapped to commits

| Phase | Commits | Hash range (In chronological order) |
|---|---|---|
| 0. Bootstrap & core | 26 | `d7c583e`…`f03bd2b`, `68fcfb6` |
| 1. Mining & networking | 20 | `3fe31e6`…`fef2d8f` |
| 2. Instrumentation | 9 | `95fd0cd`…`c563282` |
| 3. Ints, UTXO, coin selection | 11 | `32e2ac9`…`a4ba639` |
| 4. Multi-node & persistence | 8 | `f4e104f`…`a2ea16e` |
| 5. Node protocol | 6 | `46e7832`…`a6f5b3b` |
| 6. I/O restructure & crisis | 6 | `1b52f45`…`c2ade07` |
| 7. AI finish sprint | 6 | `c7538a2`…`b235ed7` |

| Metric | Value |
|---|---|
| Total commits | 103 (96 non-merge) |
| Median commits per active day | 2 |
| Single-day record | 2025-03-19 (12 commits, guhkadoo's test scaffold) |
| Largest single commit | `de02d77` +3,668/−41 (offline payment system, 31 new files) |
| Commit messages in Portuguese | ~9 explicit + idiomatic ones; English dominates after April 2025 |
| TODO artifacts | `src/TODO.txt`, `todo.txt`, `proposta.pdf`, 3 TODO-named commits |
