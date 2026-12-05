# How CleytoCoin Works — Complete Technical Design Report

**Scope:** full architecture and behaviour of CleytoCoin as of commit `b235ed7` (branch `finish-implementation`, ~9,800 lines of `src/`, ~2,300 lines of tests).
**Method:** source-level reading of every module (`src/chain`, `src/node`, `src/discovery.rs`, `src/dtss`, `src/offline`), the `README`, the proposal (`proposta.pdf` reflected in code comments) and the test suites, notably `tests/chain/offline_payments.rs` and `tests/node_network/`.

---

## Table of contents

1. [The system in one page](#1-the-system-in-one-page)
2. [Architecture and module map](#2-architecture-and-module-map)
3. [The chain layer: transactions, blocks, UTXOs](#3-the-chain-layer)
4. [Cryptography inventory](#4-cryptography-inventory)
5. [Wallets: online and offline](#5-wallets)
6. [Consensus: validation, mining and chain conflicts](#6-consensus)
7. [Networking: nodes, discovery, the message protocol](#7-networking)
8. [The offline payment subsystem](#8-the-offline-payment-subsystem)
   - 8.1 [Actors and concepts](#81-actors-and-concepts)
   - 8.2 [The CAR, DTSS and DKG](#82-the-car-dtss-and-dkg)
   - 8.3 [Deposits and their authorization](#83-deposits-and-their-authorization)
   - 8.4 [The offline payment protocol](#84-the-offline-payment-protocol)
   - 8.5 [Resynchronization and disputes](#85-resynchronization-and-disputes)
9. [Lifecycle walkthroughs (end to end)](#9-lifecycle-walkthroughs)
10. [Protocol parameters](#10-protocol-parameters)
11. [Security properties and deliberate simplifications](#11-security-properties-and-simplifications)
12. [Testing how it works](#12-testing-how-it-works)

---

## 1. The system in one page

CleytoCoin is a **UTXO-based, proof-of-work cryptocurrency with a threshold-signature layer and an offline payment protocol**, designed as the implementation artefact of an academic proposal (the "CVR/TEE/ANC" design).

The online part is a conventional design: nodes keep the full `Chain` (a flat vector of blocks plus a derived `UtxoSet`), validate incoming blocks and transactions against the whole rule set, mine blocks by PoW, gossip via TCP/HTTP JSON messages, find each other through a **discovery server**, and resolve forks by the **longest-chain rule**.

The research contribution lives in the offline part:

- a **Distributed Threshold Signature Scheme (DTSS)** built on **FROST (Ed25519)** runs between the nodes that mined blocks; together they constitute a **Collective Authority Role (CAR)** whose private key never exists in one place,
- the CAR's public key per epoch — the **CVR** — is published on the chain,
- users deposit coins into **offline wallets**, whose spending key is locked inside a (simulated) **Trusted Execution Environment (TEE)**; the CAR signs **deposit authorizations (σ_rede(txd))** after B confirmations, "moving" the coins into the offline layer,
- offline wallets pay each other **without the network**, using a **local blockchain (ANC)** signed by the TEE, a nonce-based anti-replay protocol and double-entry counters **θ**,
- when a wallet comes back online it **resynchronizes**: it publishes its local chain on the main chain, and every node settles all pending offline payments, releasing the frozen coins (or declaring the wallet `disputed` if it cheated).

```
                       ONLINE LAYER                                OFFLINE LAYER
 ┌────────────────────────────────────────────────┐   ┌──────────────────────────────────────────┐
 │  Node A ⇄ Node B ⇄ Node C   (TCP + HTTP/JSON)  │   │   Offline wallet 1 ⇄ Offline wallet 2    │
 │    │          │          │                     │   │      (TEE + local chain, no network)     │
 │    │  discovery server (registry, 10 s TTL)   │   │                                          │
 │    │          │                               │   └───────────────╥──────────────────────────┘
 │  Chain ──── UTXO set + OfflineState            │                   │ deposit / resync
 │    (blocks mined by PoW, longest chain wins)   │   ═══ chain boundary ═══
 │        │                        │              │   ═══ (only via blocks) ═══
 │  CAR = FROST DKG among eligible nodes (t,n)    │◀──┘  σ_rede(txd), resync records
 │    CVR epochs published as blocks' offline data│
 └────────────────────────────────────────────────┘
```

---

## 2. Architecture and module map

```
src/
├── chain/                    The consensus core (pure, no networking)
│   ├── transaction.rs        Transaction: inputs/outputs/txid/signing bytes
│   ├── block.rs              Block, BlockHeader, merkle root, mining
│   ├── mod.rs                Chain: validation rules, UTXO+offline state machine
│   ├── utxo.rs               PublicKey(ED/DER), OutPoint, Input, Output, UtxoSet
│   ├── wallet.rs / wallet_pk.rs   RSA keypairs, coin selection, offline persistence
│   ├── ordered_vector.rs     OrderedVec: wallet's sorted UTXO journal
│   └── utils.rs              Protocol constants & difficulty/reward/threshold policy
├── node/                     The networked runtime
│   ├── mod.rs                Node: TCP server, thread pool, NodeState, RunOptions
│   ├── miner.rs              Mining loop with competing-chain detection
│   ├── sync.rs               Discovery heartbeat, chain sync, post-update work
│   ├── dtss.rs               Node-side DKG/signing message handling (744 lines)
│   ├── identity.rs           Node key pair (signs DTSS msgs, mines, encrypts shares)
│   ├── data.rs               Chain persistence helpers
│   ├── thread_pool.rs        Custom thread pool (for the TCP accept loop)
│   ├── logger.rs / ui.rs     Logs and the ratatui terminal UI
│   └── resolve_requests/     The HTTP layer:
│       ├── endpoints.rs      /, /status, /get-transaction-pool, /messages
│       ├── methods.rs        Hand-rolled HTTPRequest/Response types
│       └── messages/         The P2P Message enum: process/ (serve) send/ (emit)
├── discovery.rs              Discovery server (proof-of-life registry, TTL 10 s)
├── dtss/mod.rs               Pure FROST cryptography: DkgSession, sign, aggregate
├── offline/                  The offline payment subsystem
│   ├── tee.rs                Simulated TEE (osk, θ, seal/unseal)
│   ├── local_chain.rs        The local chain (ANC), every block signed by the TEE
│   ├── ledger.rs             The offline ledger: coins replayed from the local chain
│   ├── protocol.rs           PaymentRequest/Offer/Response messages
│   ├── authorization.rs      CVR (NetworkKeyRecord) and σ_rede(txd)
│   ├── state.rs              What the chain remembers: OfflineState (frozen coins, deposits, CVRs) + the OfflineBlockData of a block
│   ├── resync.rs             The resync record + the settlement/dispute walk over a local chain
│   ├── attestation.rs        Vendor-signed TEE attestation
│   ├── wallet.rs             OfflineWallet = TEE + ANC on disk
│   └── serde_map.rs          BTreeMap ⇄ list-of-pairs serde helper
├── bin/
│   ├── node.rs               CLI: run a node (port, mine, discovery, key file)
│   ├── discovery.rs          CLI: run the discovery server
│   └── cleyto_coin_wallet.rs CLI: online wallet, transaction creator and the
│                             full offline-wallet state machine (file-based message
│                             exchange standing in for the secure channel)
└── error_handling/           Result/error taxonomy (BlockError, TransactionError…)
```

Two choreographic principles are worth noting because they shape everything else:

1. **Pure consensus core + dumb network shell.** Everything in `src/chain` and `src/offline` is deterministic and testable without sockets; `src/node` only carries messages and applies transitions. `Chain::validate_block` is the single source of truth for what is acceptable.
2. **State machine, not events.** Both layers are expressed as explicit state (`Chain { blocks, utxos, difficulty, offline }` and `OfflineState { frozen, deposits, authorizations, network_keys, settled, disputed, resynced_theta }`) with check-then-apply functions, rather than an event/graph model. This makes the resync settlement a pure function over states, which is what the tests exercise.

---

## 3. The chain layer

### 3.1 Addresses and ownership

Ownership is expressed by a **DER-encoded public key** (`PublicKey(Vec<u8>)`, `src/chain/utxo.rs`). Keys are **RSA (2048-bit) key pairs** generated with the `openssl` crate; a `PublicKey` can verify (SHA-256 digests) and even encrypt (RSA-OAEP) small payloads — the latter is used to deliver encrypted FROST round-2 packages to nodes. A short 8-byte hex fingerprint (first 8 of `sha256(DER)`) is used as the `Display` form.

An output does **not** carry a script: there are only two authority rules in the whole system — (i) a signature over the unsigned transaction by the output's owner; (ii) the offline-state rules ("this output is frozen / not frozen"). This simplicity is deliberate.

### 3.2 Transactions (`src/chain/transaction.rs`)

```rust
pub struct Transaction {
    version: u8,
    inputs:  Vec<TransactionInput>,   // { prev: OutPoint, signature: Option<Vec<u8>> }
    outputs: Vec<TransactionOutput>,  // { value: u64, owner: PublicKey }
    coinbase_height: Option<u64>,
    deposit: bool,                    // pays an offline wallet
    offline: bool,                    // created by a TEE; enters only via resync
    date: DateTime<Utc>,
}
```

- **OutPoint** = `(txid: [u8;32], vout: u32)` — the global address of a coin.
- **txid** = SHA-256 of `get_ordered_bytes_for_signing()`: a length-prefixed, manually framed serialization of version, coinbase marker, `deposit`, `offline`, all inputs' outpoints and all outputs. Signatures are intentionally excluded, so **signing cannot change the txid** (no transaction malleability w.r.t. signatures) and outpoints are known before signing.
- **Signing model:** every input carries the *same* signature over the same message — the whole unsigned transaction (`WalletPK::sign_all_owned_inputs_in_transaction`). A multi-owner transaction is signed once per owner, in any order; verification (`Transaction::verify`) checks each input's signature against its output's owner key.
- **`Transaction::verify(utxos) -> fee`:** every input must (1) reference an entry in the UTXO set, (2) be unique (no duplicates), (3) carry a valid signature; `Σ input values − Σ outputs` must not overflow and not be negative — the negative case is the "insufficient inputs" error, the remainder is the **fee** returned to the caller (used by the block validator to bound the coinbase).
- **Flags.** `deposit = true` designates a transaction whose *first output* pays an offline wallet. `offline = true` marks transactions created by a TEE; these are **rejected by normal validation** (`OfflineState::check_transaction` → `OfflineTransactionOutsideResync`) and can only enter the chain inside a resync record — this is what makes offline coins impossible to duplicate online.
- A `Transaction::default()` builds a self-signed, fake-input transaction used as filler in tests.

### 3.3 Blocks and the merkle tree (`src/chain/block.rs`)

```rust
pub struct Block {
    version, previous_hash: String, height: u64,
    timestamp: DateTime<Utc>, hash: String,
    merkle_root: [u8;32], nonce: u64, miner_key: Vec<u8>,
    transactions: Vec<Transaction>,        // [0] is the coinbase
    offline: OfflineBlockData,             // CVRs, σ_rede(txd), resyncs
}
```

- **Hash preimage:** the block is hashed as a JSON string with hand-built section markers (`BEGIN::…::END_VERSION::`, `::END_NONCE::BEGIN_MINER::`…) covering version, previous hash, merkle root, height, timestamp, nonce, hex miner key and a hash of the offline data. The offline data is hashed separately (`offline_hash`) so the miner computes it **once** and not at every nonce.
- **Merkle root:** SHA-256 binary tree over `txid`s. If the leaf count is not a power of two, the *last* leaf's txid is duplicated (padded) until it is — the Bitcoin-classic construction, including its duplicate-leaf ambiguity. Empty transaction lists have a zero root (but in practice every block has a coinbase).
- **`Block::candidate(chain, pool, miner)`:** builds the next block: snapshots the chain's UTXO + offline state, then greedily iterates the pool **in order**, keeping every transaction that validates against the snapshot (`validate_transaction_in`), skipping any whose inputs another accepted candidate already spent, accumulating fees. Finally prepends a **coinbase** paying `BLOCK_REWARD + fees` to the miner key.
- **Genesis block:** height 1, `previous_hash = "Foguete nao da re"` (a Brazilian locomotive reference), fixed Bitcoin-Genesis timestamp (`1231006505`), and a hash placeholder string `"The_Times_03_Jan_2009_Chancellor_on_brink_of_second_bailout_for_banks"`. Because the genesis timestamp is fixed, all nodes built from the same genesis outputs share the identical genesis hash — the anchor against which chains are compared.

### 3.4 The UTXO set (`src/chain/utxo.rs`)

`UtxoSet` is a `HashMap<OutPoint, TransactionOutput>` (serialized as a list of `UTXO` structs because JSON map keys must be strings). It has exactly two operations: `apply(tx)` (remove spent, add new — *no validation, by contract*) and read helpers (`owned_by`). All spend-authority checking lives in `Transaction::verify`; the set is a dumb store. The chain and every node-level transformation (`candidate`, `filter_valid_pool`, resync settlement) clone the set, mutate the copy, and keep it only on success — an explicitly pessimistic, allocation friendly design at this scale.

---

## 4. Cryptography inventory

All crypto comes from the `openssl` crate plus `frost-ed25519 v3`. No scheme is implemented by hand; the earlier hand-rolled `HashedData`/`rsa` setup was replaced in April 2025.

| Purpose | Primitive | Where used |
|---|---|---|
| Coin ownership / tx signatures | RSA 2048, `Signer`/`Verifier` with SHA-256 (PKCS#1 v1.5) | tx inputs, local-chain blocks, DTSS message framing |
| Payload encryption | RSA-OAEP (~190-byte plaintext limit) | delivering FROST round-2 DKG packages to each participant |
| Block hash / PoW | SHA-256 over the framed preimage; difficulty = leading **hex** zeros | `Block::calculate_hash_with`, `meets_difficulty` |
| Block merkle root | SHA-256 binary tree of `txid`s | `Block::calculate_merkle_root` |
| Local-chain block hash | SHA-256 over `(index, previous_hash, entry)` JSON | `LocalBlock::hash_of` |
| Threshold key (CAR) | **FROST over Ed25519** — round-2 of DKG per-participant encrypted packages; Schnorr-style 2-round signing, t-of-n | `src/dtss`, node `dtss.rs` |
| FROST identifiers | `Identifier::derive(pubkey)` — deterministic, so all nodes agree on identifiers | every session map |
| TEE attestation | Vendor RSA key shipped as `src/offline/vendor_key.pem` signs `(ovk, software_hash)` where `software_hash = sha256(source of tee.rs)` | `TeeAttestation` |
| Nonces | `rand::random::<[u8;32]>()` for payment nonces δ; FROST `round1::commit` for signing nonces | offline protocol, thresholds signing |
| Message authenticity between nodes | RSA signature by the node identity over the serialized `DtssPayload` | `SignedDtssMessage` |

Note the deliberate split: RSA for identity/ownership and payload wrapping (OAEP), Ed25519-FROST exclusively for the collective authority. They never mix formats.

---

## 5. Wallets

### 5.1 Online wallet (`Wallet`, `WalletPK`)

- Holds an RSA key pair (`wallet_pk.rs`) plus an `OrderedVec<UTXO>` journal of spendable coins (ordered by value for coin selection).
- **Coin selection** (the September 2025 work, `45b76c4`/`942903d`/`a4ba639`): the classic Bitcoin-wallet two-algorithm pipeline — **accumulate smaller coins first (try to use all small ones)**, falling back to **branch-and-bound**, which searches for an exact-minimum change-free combination. This is beyond what a toy needs and is unit-tested in `tests/chain/test_coin_selection.rs`.
- Node keys and user keys are the same RSA type: a node's identity (`NodeIdentity`) is just a `WalletPK` with roles — its DER is the `miner_key` of blocks it mines (receiving the coinbase), and it signs/decrypts DTSS traffic.
- Wallets persist as PEM files (`wallets/*`, `bin/cleyto_coin_wallet.rs`).

### 5.2 Offline wallet (`offline::wallet::OfflineWallet`)

A pair `(Tee, LocalChain)` where the TEE holds the secret and the ANC (chain) lives on disk:

```
OfflineWallet
├── tee: Tee (sealed state → tee.sealed, plain JSON = "sealed" by convention)
│     ├── osk: WalletPK (the offline signing key; ovk is its public half)
│     ├── attestation: TeeAttestation (vendor-signed proof of genuineness)
│     ├── theta: u64                   ┐ anti-rollback anchors: the TEE only
│     ├── head: [u8;32]                ┘ accepts an ANC matching exactly these
│     ├── network_keys: Vec<NetworkKeyRecord>   (copies of CVRs)
│     ├── ledger: OfflineLedger (available/pending/released/coins/deposits)
│     └── outstanding_nonces: BTreeMap<δ, amount>
└── anc: LocalChain (local_chain.json, untrusted store, all blocks TEE-signed)
```

Every operation goes through the TEE, which *checks the ANC matches its internal θ/head* first, then produces a signed block the wallet appends to the ANC — the TEE never writes the chain itself, mirroring a real TEE's "produce a side-effect record for the untrusted world" model.

---

## 6. Consensus

### 6.1 Validation (`Chain::validate_block`, `src/chain/mod.rs`)

A block is acceptable on top of the current chain iff, in order:

1. `previous_hash` equals the tip, and `height` equals `tip + 1`;
2. the stored `hash` matches a recomputation from the header fields (which binds miner key, nonce, merkle root and the offline data hash);
3. the hash meets the difficulty (leading hex zeros);
4. the stored merkle root matches the recomputed tree of the block's transactions;
5. transaction[0] is a coinbase with `coinbase_height == block.height` and nothing else is a coinbase or input-less;
6. every transaction, **in order**, validates against the (evolving) UTXO set *and* the offline rules (`validate_transaction_in`):
   - `offline.check_transaction`: rejects `offline`-flagged transactions (they enter only through resyncs), rejects spending of **frozen** outpoints, rejects degenerate deposits (no outputs / zero first output);
   - `Transaction::verify`: signature, UTXO existence, balance, fee;
7. the coinbase's total ≤ `BLOCK_REWARD + Σ fees`;
8. finally the block's **offline data** is applied and validated (`apply_offline_data`): CVRs in strict epoch order from eligible miners, deposit authorizations with sig-verifications and ≥ B confirmations, then resync settlements (each of which re-validates and mutates UTXOs). Any invalid offline datum makes the whole block unacceptable — there is no "skip invalid records" path at validation time (only `add_block_unchecked`, used for the trusted genesis/pre-validated additions, silently skips them, per its contract "it would have been rejected by validate_block").

### 6.2 Mining (`src/node/miner.rs`)

`mining_loop` runs while the node is alive:

- Wait until `min_block_interval + jitter` since the last block; jitter is a fresh random fraction of the interval each round (fork-avoidance nonce between equal-rate nodes).
- Take one lock tick: build `Block::candidate` from the pool and `sync::fill_candidate_extras` (DTSS data to mine).
- **Mine without holding the lock**: `mine_block_until` increments the nonce, and every 4096 attempts checks `should_stop` = stop-flag ∨ *the chain tip changed*. So the moment a competing block arrives, the round is abandoned.
- On success, re-lock and `try_push_to_chain` (full validation — the local chain may have changed between the last `should_stop` check and the lock); on rejection just log and retry.

Difficulty is a **constant** (`PROOF_OF_WORK_DIFFICULTY = 4` leading hex zeros; tests use 1). There is no retargeting and no chain-work accumulation.

### 6.3 Conflicts and the longest-chain rule (`src/node/sync.rs`, `NodeState::replace_chain`)

- On any sign of divergence, a node asks all peers `GetChain`, parses each answer, **fully re-validates** each chain from genesis (`Chain::from_blocks` — never trusts foreign block vectors), requires the same genesis header, and adopts the **longest valid chain** if strictly longer than its own.
- `replace_chain` is a careful reorganization routine: it finds the fork point by walking both block vectors while hashes agree, returns every transaction of the abandoned fork (skipping coinbases) plus the node's current pool into a merged pool, returns the abandoned blocks' offline data into `pending_offline` (so CVRs/authorizations/resyncs that were mined on the losing fork get re-mined), swaps the chain, then re-filters the pool with `filter_valid_pool`.
- After every chain change, `after_chain_update` triggers: pool filtering, pruning of pending offline data, possible DKG restart (if the eligible set changed) and re-sending of unfinished DKG messages, and deposit-authorization coordination for deposits that reached confirmations.

---

## 7. Networking

### 7.1 Node runtime (`src/node/mod.rs`)

A node is: one `TcpListener` (on 127.0.0.1 by default, port 9473) served by a **custom thread pool** (one thread per CPU), a `NodeState` behind an `Arc<Mutex<…>>`, plus background threads (discovery heartbeat, mining loop) and a **Unix domain socket** used exclusively as a control channel (`kill`), which is how the host process (and the tests) terminate a node deterministically.

Endpoints:

| Route | Method | Purpose |
|---|---|---|
| `/` `index.html`, `/favicon.ico` | GET | human landing page |
| `/status` | GET | JSON: status, block height, last hash, #peers, #eligible nodes, pool size |
| `/get-transaction-pool` | GET | the mempool as JSON |
| `/messages` | POST | **the only POST plane**: every inter-node message and every user submission (a transaction is `Message::Transaction`) arrives here, deserialized into `Message` |

HTTP is parsed by hand (`parse_http_request`: status line, case-insensitive headers, content-length bodies) into a typed `HTTPRequest` whose `Method` is an enum carrying the parsed payload — the "invalid states unrepresentable" refactor of April 2025.

### 7.2 Discovery (`src/discovery.rs`)

A separate process (port 9400) keeps a registry of `ConnectedNodeInfo { public_key (PEM), address }` → last-seen instant. Nodes POST `/register` every 2 s (`HEARTBEAT_INTERVAL`) and receive the alive list (TTL 10 s, `NODE_TTL`). Registration replies replace the whole peer set, so the advertised list is exactly the live network; the answer is diffed against the current peer set:

- new nodes → notified of ourselves (`NewNode`) and immediately `sync_chain`ed;
- vanished nodes → dropped from the peer set.

The registry keys on `(key, address)` and replaces any entry with the same address, so restarts on a port re-bind cleanly. Sybil resistance of the *CAR* is not the registry's job — eligibility for the CAR (§8.2) requires having mined blocks.

### 7.3 The message plane (`Message`, `message_struct.rs`)

All inter-node traffic is one JSON enum POSTed to `/messages`:

```
CheckBlock(header)  CheckTransaction(header)   ← do you have it? (existence probes)
Block(block)        Transaction(tx)            ← here is new data
.GetData(Block|Transaction header)             ← give me the full object
GetChain                                       ← sync/conflict resolution
Ping                                           ← liveness
GetUtxos(key)                                  ← wallet funding queries
NewNode(peer_info)                             ← peer introduction
Dtss(signed_payload)                           ← DKG rounds 1&2, sign round 1&2
NetworkKey(cvr)   DepositAuthorization(sig)  Resync(record)
GetDepositAuthorization(txid)  GetNetworkKeys
KeyRefresh (kept as a no-op for compatibility)
```

Send/relay semantics: `send_message` POSTs to all given peers concurrently (best effort, answers collected); received CVRs/authorizations/resyncs are validated locally first (`add_pending_*`), then **relayed to all peers** (simple flooding, no seen-cache in the transport — the pending-state dedup plays that role at the semantic layer). `GetChain` answers with the *entire* chain — fine at prototype scale, the obvious first thing to replace with header-sync if it grew.

### 7.4 The DTSS plane in detail (`src/node/dtss.rs` + `src/dtss/mod.rs`)

DTSS messages are RSA-signed by the sender (`SignedDtssPayload{from, payload, signature}` — signature verified before anything else). Payloads:

- `DkgRound1 { epoch, participants, threshold, package }` — broadcast to all participants. On receipt, the node (i) checks the invitation (`check_dkg`: participants sorted+unique, ≥ MIN_NODES_FOR_CAR, threshold = `car_threshold(n)`, epoch = current count of CVRs, self and sender are participants, every participant has mined ≥ 1 block of *this* chain), (ii) lazily starts its own DKG part if not running, (iii) when all round-1 packages arrived, runs `dkg::part2` and sends each peer its **RSA-OAEP-encrypted** round-2 package (only the recipient can learn its share), (iv) tries to finish. Unfinished sessions remember everything they sent (`dtss.sent`) and **re-send it after every chain update** — this is the retry discipline that lets lagging or restarting nodes still complete the DKG.
- `DkgRound2 { epoch, participants, encrypted_package }` — decrypt with the node key, `receive_round2`, try `dkg::part3` (FROST's blame/verification included). On completeness the node stores its `(KeyPackage, PublicKeyPackage)` **keyed by the CVR's serialized verifying key** and: adds the epoch's `NetworkKeyRecord` to *pending offline data* (validated again when mined) and broadcasts the record to all peers — because every miner, not just participants, must be able to publish it.
- `SignCommit { authorization }` / `SignShare { authorization, signing_package }` — a signer first re-derives *what it would be signing for itself*: `share_to_authorize` re-checks the deposit exists, has enough confirmations, isn't already authorized, matches the deposit and CVR epoch, and only then produces FROST round-1 commitments (nonces kept locally, keyed `(session, coordinator)` since two coordinators may run concurrently) or round-2 shares. Crucially, the signer verifies the signing package's embedded message equals the authorization's message → **a coordinator cannot make signers sign anything but the canonical σ_rede(txd) message**.

Deposits to be authorized are also self-triggered: `dtss_after_update` elects a **coordinator per rotation** — `participants[(deposit.epoch_height + wait/3) % n]`, so a stuck coordinator never blocks a deposit for more than 3 blocks' worth of turns — and spawns `coordinate_authorization`, a two-round FROST client run. The result is verified locally against the CVR before being put in pending data and flooded. Ties: at most **threshold (t) of n** commitments/shares are requested; the BTreeMap of participants guarantees a canonical signer order, so all coordinators construct identical signing packages.

---

## 8. The offline payment subsystem

This is the heart of the thesis contribution; the following is the full design as implemented. Terminology follows the proposal: **CAR** (collective authority), **CVR** (collective verification record = the epoch's FROST verifying key), **σ_rede(txd)** (network signature authorizing a deposit), **osk/ovk** (TEE's offline signing key pair), **ANC** (the local chain, untrusted storage), **θ** (monotonic operation counter), **M_sucesso/M_erro** (receiver's answer), **δ** (payment nonce).

### 8.1 Actors and trust model

| Actor | Holds | Trust |
|---|---|---|
| Network nodes | chain, UTXO set, offline state, CAR shares (t-of-n) | honest collectively; individual nodes untrusted |
| CAR (FROST group) | threshold key of the current epoch | signs deposit authorizations |
| Offline wallet's **TEE** | osk, θ, head hash, ledger | assumed tamper-proof (assumption 2 of the proposal; *simulated* in code) |
| Offline wallet's **ANC** | the local chain | fully untrusted — every block TEE-signed, every check reconstructs from it |
| Receiver/sender wallets | attestations, offers | verify each other via attestations and chain signatures |

The governing idea: *the network can only be convinced by things signed either by the CAR (online authority) or by a TEE (hardware authority)*, and *an offline wallet's entire spendable state is a pure function of its TEE-signed local chain* — so double-spends offline can never be prevented, only **detected and punished** at resync.

### 8.2 The CAR, DTSS and DKG

- **Eligibility.** A node is eligible if it mined ≥ 1 block (`MIN_BLOCKS_TO_BE_ELIGIBLE`) of *the current chain* (reorgs invalidate) and is reachable. With ≥ 3 eligible nodes (`MIN_NODES_FOR_CAR` — the Sybil cost floor), any node may start a DKG for the next epoch when the eligible *set* changed (`dtss_after_update`).
- **DKG.** FROST 3-round DKG: part1 (broadcast commitments), part2 (pairwise secrets, point-to-point, RSA-OAEP wrapped), part3 (share verification + key derivation). The threshold is **⌊2n/3⌋ + 1** (`car_threshold`) — cheating requires colluding with a third of the mining power. Every participant ends with (a) the same **CVR**: serialized FROST verifying key, (b) its own `KeyPackage` (private share), kept keyed by CVR bytes.
- **Epochs and re-keying.** Every CVR is published as a block's offline data with a strict epoch number = count of prior CVRs. Old epochs remain valid for *verifying* old signatures; only the newest epoch may produce *new* authorizations. Eligibility changes ⇒ new DKG ⇒ new CVR — no proactive secret sharing (refresh) yet (listed in `src/TODO.txt` as intended future work: FROST refresh/repair instead of a fresh DKG).
- **Offline wallets learn CVRs** by trusting the chain (fetched via `GetNetworkKeys` / read from chain sync; the wallet CLI's `Import` step). They are trusted verbatim (assumption 3: the online network's operations are trusted), which is exactly why the CAR hierarchy must not be Sybiled.

### 8.3 Deposits and their authorization

Depositing online coins into an offline wallet:

1. **User** builds a `deposit` transaction (flag `deposit=true`): inputs = the online coins; output[0] = `amount → ovk` (the offline wallet's TEE public key), change outputs follow. Signed like any transaction (`offline::wallet::deposit_transaction`).
2. Once mined at height h, the deposit's first output becomes a **frozen UTXO**: `OfflineState::apply_transaction` inserts it into `frozen[coin.outpoint] = ovk` and registers `PendingDeposit { height, coin }`. Frozen outputs **cannot be spent online** by anyone (rule 6, §6.1) — publication of the deposit is irreversible except through the offline layer.
3. After `DEPOSIT_CONFIRMATIONS = 2` further blocks, the deposit enters `deposits_to_authorize`. The rotating coordinator (§7.4) drives a threshold signature over the authorization message:

```
"CLEYTOCOIN_DEPOSIT_AUTHORIZATION_V1" ‖ deposit_txid ‖ len(ovk) ‖ ovk
‖ coin.outpoint.txid ‖ vout ‖ value ‖ epoch
```

The result, **σ_rede(txd)**, lands in pending data, is flooded (`DepositAuthorization` message), and mined in a block's offline data. Only *then* does it exist on-chain (`apply_authorization`), where the wallet can import it.

**Authorizations are unforgeable** (t-of-n FROST signatures verified against the CVR) and **replay-safe per deposit** (a deposit authorizes at most once — duplicate authorizations are rejected); the message binds txid+coin+epoch, so an authorization cannot be re-pointed at another coin owner.

### 8.4 The offline payment protocol

Between two TEE-equipped wallets, entirely offline (`offline/protocol.rs`, `tee.rs`):

```
Receiver (Bob)                        Sender (Alice)
──────────────                        ──────────────
1. payment_request(amount)
   δ ← random 256-bit
   outstanding_nonces[δ] = amount
   └── PaymentRequest{δ, amount, attestation_B}──▶
                                        2. create_payment(request, anc):
                                           verify B's attestation (genuine TEE)
                                           select biggest coins first ≥ amount
                                           tx: outputs [amount → ovk_B, change → ovk_A]
                                           freeze inputs (ledger.pending)
                                           append ANC block "Sent" (TEE-signed) → θ+1
                                           σ_cart(θ, δ) over θ‖δ
   ◀── PaymentOffer{tx, authorizations(σ_rede of each input's deposit),
                    attestation_A, full local chain ending in the Sent block,
                    θ, δ, σ_cart(θ,δ)}
3. accept_payment(offer):
   δ known? (else replay → refuse; δ burned regardless of outcome)
   verify A's attestation
   verify every block of A's chain (sig + linkage)  ← tamper detection
   θ == chain length, and σ_cart(θ, δ) valid       ← freshness binding
   last block is exactly THIS payment to ovk_B with δ
   replay A's history → ledger → the offered tx's inputs exist and are unspent
   tx verifies against those inputs (signatures, balance), fee == 0
   received ≥ amount asked
   append "Received{offer, accepted, reason}" → θ+1   (even on failure!)
4. PaymentResponse{ txid, δ, M_sucesso|M_erro, σ_B }
                                        5. finish_payment(response):
                                           "SentResult" block: success → outputs become
                                           spendable; error → inputs thawed
```

The subtle points, all enforced by code:

- **The offer carries the sender's whole history** (`sender_chain`), because an offline coin's proof of unspentness is "exists unspent when replaying every payment my TEE ever signed". The receiver trusts the *signatures* (TEE-attested key), not the sender's honesty.
- **θ and δ are bound cryptographically** by σ_cart(θ, δ): the receiver proves the sender committed to this exact counter for this exact request, and θ must equal the chain length — loose bounds (an old chain re-signed? impossible: the TEE can't have signed twice) vs. rolled-back chains is the one thing θ cannot catch, because θ is only enforced ≥ by the *network* at resync (§8.5).
- **A rejected offer still burns the nonce and increments θ** — supported experimentally: replay of the same offer is caught, and `M_erro` paths are fully exercised in tests.
- **Balance invariant:** the receiver only *counts* money (adds to its ledger) on the "Received/accepted" block; the sender only *spends* on the "SentResult/success" block. Between steps 2–5 both parties' ledgers show the payment as pending/frozen — the two-phase-commit of offline money.

### 8.5 Resynchronization and disputes

When a wallet wants its coins back on-chain (`offline::resync.rs`):

1. The TEE appends a final `ResyncRequested` block and the wallet builds a `ResyncRecord { attestation, local_chain }`, submitted as a `Resync` P2P message → pending data → mined.
2. **Validation at block time** (`OfflineState::settle_resync` → `check_resync_record`), sequential and strict:
   - attestation genuine (vendor signature + current `software_hash`),
   - `LocalChain::verify`: indices 1..n, hash-linkage, **every block's signature by the attested ovk**,
   - chain ends with `ResyncRequested`,
   - replay protection: `resynced_theta[ovk] < θ` strictly — the same or an older local chain is rejected (so resyncs are idempotent and monotone even across forks).
   The record itself invalid → the whole block is rejected; from here on the walk only *settles or disputes*.
3. **Settlement** (`settle_history`): a straight-line walk over one wallet's history, whose outcome is a `Settlement { disputed, pending_inputs }`:
   - deposits must carry the on-chain authorization (identical bytes) else `disputed = true`;
   - a `Sent` payment parks its transaction until its `SentResult` arrives: an answered payment (receiver-signed `M_sucesso`) settles via `settle_transaction` — inputs unfrozen from `frozen`, `UtxoSet` transformed, fresh outputs re-frozen under their new owner (possibly the same wallet, enabling chains of offline payments); each txid settles **once globally** (`settled` set) so the sender's and receiver's copies converge;
   - `Received{accepted:true}` entries go through `settle_received_payment`: the receiving side of an offline payment can be settled entirely from the receiver's record, importing the **sender's** attached history first (cross-wallet recursion capped at `MAX_SETTLEMENT_DEPTH` 32 as a DoS guard) since coins may have been received offline from third parties; only the tampering verdict of the sender's walk carries over — the sender's unanswered payments are handled by its own resynchronization;
   - payments without an answer keep their inputs frozen (`settlement.pending_inputs`).
   Any inconsistency — inputs not frozen, signature failure (`transaction.verify` fails), double spend between branches, tampered sub-chain — does **not** abort: it marks the wallet `disputed`.
4. **Outcome** (`conclude_resync`): θ is recorded; a clean wallet has all its frozen coins released to the UTXO set (minus the inputs of still-pending payments) and can `withdraw` them online (a normal transaction the TEE signs). A disputed wallet's coins **stay frozen** — disputed is sticky, only resolvable by out-of-band procedures. The `cloned_tee_double_spend_is_caught_on_resync` test exercises exactly the central punishment property: two conflicting settlements can't both happen; the later resync marks the receiver disputed and its coins remain frozen, so *stealing is impossible, only losing*.

---

## 9. Lifecycle walkthroughs

### 9.1 Bringing up a network

```
cargo run --bin discovery            → registry on :9400
cargo run --bin node -- --mine --discovery … (× ≥3, same genesis config)
  each node: gen identity → bind TCP → register (heartbeat 2 s)
  discovery returns alive set → NewNode intros → sync_chain
  as soon as 3 nodes mined ≥1 block: eligible set stabilizes
  → DKG epoch 0 → CVR broadcast → mined into next block
```

### 9.2 An online payment (the everyday path)

```
user A: GET /get-utxos (via Message::GetUtxos) → coin selection (accum./B&B)
        build tx → sign inputs → POST /messages (Message::Transaction)
        → process_new_transaction: validate against chain → pool → relay to peers
every miner: candidate selects it (fee → coinbase) → mines → try_push_to_chain
        → notify_new_block to peers → each validates → chain grows
        → pool re-filtered (spent inputs dropped)
```

### 9.3 The full offline round trip (the thesis scenario)

```
deposit → B confirmations → σ_rede(txd) mined → wallet Import (TEE verifies CAR sig,
        freezes nothing online, θ+1)  →  request/offer/response/finish (all offline, §8.4)
        → wallet keeps paying others offline (coins propagate between local chains)
        → Resync record mined → nodes settle → coins live on the chain again
```

---

## 10. Protocol parameters (`src/chain/utils.rs`)

| Parameter | Value | Meaning |
|---|---|---|
| `PROOF_OF_WORK_DIFFICULTY` | 4 leading hex zeros | PoW (≈ 1/65 536 per try); tests use 1 |
| `BLOCK_REWARD` | 5 000 units | coinbase, plus transaction fees |
| `MIN_NODES_FOR_CAR` (N) | 3 | minimum eligible nodes before a CAR is formed |
| `MIN_BLOCKS_TO_BE_ELIGIBLE` | 1 | blocks mined on the current chain to hold a CAR share |
| `car_threshold(n)` (t) | ⌊2n/3⌋+1 | FROST threshold |
| `DEPOSIT_CONFIRMATIONS` (B) | 2 | blocks before σ_rede(txd) may be issued |
| `COORDINATOR_TURN_BLOCKS` | 3 | deposit-authorization coordinator rotation |
| `NODE_TTL` | 10 s | discovery liveness |
| `HEARTBEAT_INTERVAL` | 2 s | re-registration cadence |
| `MAX_SETTLEMENT_DEPTH` | 32 | resync recursion guard |

---

## 11. Security properties and deliberate simplifications

**Properties actually enforced by the code:**

1. *No coin creation outside coinbases and (offline) re-freezing of existing value* — arithmetic is `checked_*` everywhere, coinbase bounded by reward+fees.
2. *No double spend of a UTXO within a block or across the pool* — per-block in-order validation against evolving state + pool filtering.
3. *Signature-granted authority only* — every input proven by one signature over the tx commitment; txids exclude signatures (no malleability), signatures never sign themselves.
4. *σ_rede(txd) unforgeable without t colluding miners*, bound to a specific frozen coin.
5. *Frozen coins unspendable online*; offline coins can only return via a resync signed by an attested TEE.
6. *Replay-proof offline payment requests* — per-nonce single use regardless of outcome; θ‖δ bound together.
7. *Resyncs are monotone and idempotent* — a wallet can never "take back" a settlement, and a stale chain is rejected.
8. *Offline double spend ⇒ detection + freeze (not theft)* — cloning a TEE is caught at the first conflicting settlement.

**Deliberate simplifications** (each is a documented design decision, not an oversight):

- Fixed difficulty, longest-chain-not-most-work conflict resolution, whole-chain `GetChain` sync.
- Central discovery server (the only non-P2P component by design; a well-known address, not a trust root for money).
- The TEE is simulated: the "sealed" state is plain JSON on disk and θ/anti-rollback is software-enforced; there is no SGX/TrustZone integration (listed in `src/TODO.txt`).
- Attestation "software measurement" hashes the TEE's source file at compile time — a stand-in for real remote attestation.
- Flood-relay without a transport-level seen-cache; whole-chain responses; JSON everywhere (offer payloads are large — also noted in the TODO: hex/base64 + compact encoding intended).
- Two async runtimes coexist (`tokio` features for the wallet CLI's reqwest, `async-std::task::block_on` bridging inside discovery/DTSS sends).
- Fees exist but don't influence transaction selection or ordering; `BLOCK_REWARD` is constant and unhalving.

For the thesis, these maps cleanly onto the proposal's own assumption list: assumption 1 (network is eventually synchronous — the discovery/heartbeat model), assumption 2 (TEE tamper-resistance — simulated), assumption 3 (online operations are trusted — CVRs trusted verbatim offline).

---

## 12. Testing how it works

The test-suite is the best executable documentation of the above; it encodes the same properties in executable form:

| Test file | What it proves |
|---|---|
| `tests/chain/offline_payments.rs` (409 lines) | deposit freezing; forged σ_rede refused; the whole §8.4/§8.5 cycle incl. multi-hop offline payments, replay/refusal, resync ordering, tampered chain detection, unanswered payments staying frozen, **cloned-TEE double spend caught and punished** |
| `tests/dtss` (unit) | 3-of-4 DKG: all equal CVRs, t signers suffice, t−1 cannot sign |
| `tests/chain/block_validation.rs` | every rejection branch of §6.1 exercised |
| `tests/node/messages.rs`, `handle_requests.rs` | P2P message plane semantics (mock streams) |
| `tests/node_network/*` | **live networks**: discovery, block/tx propagation, chain-conflict resolution, and `offline.rs` running the DTSS between real node processes |
| `tests/node/dtss_messages.rs` | characterization of the DTSS plane (§7.4) through real loopback servers: three eligible nodes run the DKG, end up with the same CVR, and hold a share of the CAR once it is mined; a node that was a block behind and missed the DKG messages completes it through the replays after it syncs; a confirmed deposit is authorized by the coordinator's threshold signature (same σ_rede everywhere, coins stay frozen, a second sign request is refused once mined); every refusal of a DTSS message: bad signature, wrong epoch, ineligible/left-out participant, outsider sender, wrong threshold, unsorted list, unknown DKG round 2, sign request of an unknown deposit; and, for the signing rounds, a holder of the CAR answers a sign request with its commitments but refuses to sign another message and refuses a share request that had no commitments first — the safety net for the readability rewrite of `src/node/dtss.rs` |
| `tests/chain/test_coin_selection.rs`, `test_ordered_vec.rs` | wallet-side algorithms |

All 74 tests pass at review time (1 pre-existing ignored).

---

### Concluding remarks

CleytoCoin is best summarized as **"Bitcoin's online half, done conventionally and compactly, plus a research-grade offline layer bolted on through chain-level state machines"**. The online half (§3–§7) is deliberately unambitious — UTXO model, PoW, longest chain, flood gossip — which keeps the consensus surface small and auditable. The offline half (§8) is where the novelty lives, and its trust architecture is coherent end to end: the CAR (threshold of miners) and the TEE (attested wallet) are the only two entities that can move value, offline value is a *pure function of TEE-signed history*, and the resync protocol is the single reconciliation point where honesty is cheap, fraud is detectable, and fraud never yields profit — only loss of the disputed collateral.
