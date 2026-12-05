//! Offline payments, as described in the proposal:
//!
//! - `authorization`: the network's keys (CVR) and the deposit authorizations σ_rede(txd) the
//!   network signs with the CAR, split between the eligible nodes with the DTSS
//! - `attestation`: proof that a wallet key (ovk) lives inside a genuine TEE
//! - `local_chain`: the local blockchain kept in the untrusted environment (ANC), with every
//!   block signed by the TEE
//! - `ledger`: the coins of an offline wallet, computed by replaying its local chain
//! - `tee`: the simulated TEE, holding the osk, the counter θ and the offline coins
//! - `protocol`: the messages exchanged by two offline wallets
//! - `resync`: how the network checks a local chain and settles its payments
//! - `state`: what the chain remembers about offline payments (frozen coins, deposits, CVRs)
//! - `wallet`: the offline wallet (TEE + ANC) with persistence

pub mod attestation;
pub mod authorization;
pub mod ledger;
pub mod local_chain;
pub mod protocol;
pub mod resync;
pub mod state;
pub mod tee;
pub mod wallet;

pub(crate) mod serde_map;

pub type Txid = [u8; 32];
