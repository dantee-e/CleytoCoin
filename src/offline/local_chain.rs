//! The local blockchain of an offline wallet. It is stored in the untrusted environment (ANC),
//! but every block is signed by the TEE, so tampering with it is detected by anyone checking
//! the signatures (the receivers of its payments and the network on resynchronization).

use openssl::sha::sha256;
use serde::{Deserialize, Serialize};

use super::authorization::{DepositAuthorization, NetworkKeyRecord};
use super::ledger::OfflineLedger;
use super::protocol::{PaymentOffer, PaymentResponse};
use super::Txid;
use crate::chain::transaction::Transaction;
use crate::chain::utxo::PublicKey;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub enum LocalEntry {
    /// Coins authorized by the network for offline use
    Deposit {
        deposit: Transaction,
        authorization: DepositAuthorization,
    },
    /// A payment sent, its inputs are frozen by the TEE until the receiver answers
    Sent {
        transaction: Transaction,
        receiver: PublicKey,
        nonce: [u8; 32],
    },
    /// The receiver's answer (M_sucesso or M_erro) to a payment sent
    SentResult {
        txid: Txid,
        response: PaymentResponse,
    },
    /// A payment received, accepted or not. The offer carries the sender's local chain.
    Received {
        offer: Box<PaymentOffer>,
        accepted: bool,
        reason: Option<String>,
    },
    /// The wallet asked the network to resynchronize. The coins it had stop being usable
    /// offline: they are released online by the network.
    ResyncRequested,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct LocalBlock {
    /// Equal to the TEE's counter θ after this block
    pub index: u64,
    pub previous_hash: [u8; 32],
    pub entry: LocalEntry,
    /// σ_carteira(bloco), made by the TEE with the osk
    pub signature: Vec<u8>,
}

impl LocalBlock {
    pub fn hash_of(
        index: u64,
        previous_hash: &[u8; 32],
        entry: &LocalEntry,
    ) -> [u8; 32] {
        let serialized = serde_json::to_vec(&(index, previous_hash, entry))
            .expect("Local block serialization can't fail");
        sha256(&serialized)
    }

    pub fn hash(&self) -> [u8; 32] {
        Self::hash_of(self.index, &self.previous_hash, &self.entry)
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct LocalChain {
    pub blocks: Vec<LocalBlock>,
}

impl LocalChain {
    pub fn theta(&self) -> u64 {
        self.blocks.len() as u64
    }

    pub fn last_hash(&self) -> [u8; 32] {
        self.blocks.last().map(|b| b.hash()).unwrap_or([0; 32])
    }

    /// Integrity of the chain: consecutive indexes from 1, each block pointing to the previous
    /// one and signed by `ovk`'s TEE
    pub fn verify(&self, ovk: &PublicKey) -> Result<(), String> {
        let mut previous = [0u8; 32];
        for (i, block) in self.blocks.iter().enumerate() {
            if block.index != i as u64 + 1 {
                return Err(format!("Block {i} has index {}", block.index));
            }
            if block.previous_hash != previous {
                return Err(format!(
                    "Block {} doesn't point to the previous one",
                    block.index
                ));
            }
            let hash = block.hash();
            if !ovk.verify(&hash, &block.signature).unwrap_or(false) {
                return Err(format!(
                    "Block {} was not signed by the wallet's TEE",
                    block.index
                ));
            }
            previous = hash;
        }
        Ok(())
    }

    /// Replays the chain, computing the wallet's offline coins. Errors if the history is
    /// inconsistent (unauthorized deposit, coin spent twice, answer to a payment never sent).
    /// The chain's signatures must be checked before, with `verify`.
    pub fn ledger(
        &self,
        ovk: &PublicKey,
        network_keys: &[NetworkKeyRecord],
    ) -> Result<OfflineLedger, String> {
        let mut ledger = OfflineLedger::default();
        for block in &self.blocks {
            ledger.apply(&block.entry, ovk, network_keys)?;
        }
        Ok(ledger)
    }
}
