//! The offline ledger: the coins of an offline wallet, computed by replaying the entries of
//! its local chain. The TEE keeps one to know what can be spent offline; the receivers of
//! payments and the network compute it again from the chain to check nothing was spent twice.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::authorization::NetworkKeyRecord;
use super::local_chain::LocalEntry;
use super::protocol::PaymentResult;
use super::Txid;
use crate::chain::transaction::Transaction;
use crate::chain::utxo::{OutPoint, PublicKey, UTXO};

/// Coins of an offline wallet, computed from its local chain
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct OfflineLedger {
    /// Spendable offline
    #[serde(with = "super::serde_map")]
    pub available: BTreeMap<OutPoint, UTXO>,
    /// Payments sent without an answer: their inputs are frozen
    #[serde(with = "super::serde_map")]
    pub pending: BTreeMap<Txid, (Transaction, PublicKey, Vec<UTXO>)>,
    /// Coins that stopped being usable offline because of a resynchronization
    #[serde(with = "super::serde_map")]
    pub released: BTreeMap<OutPoint, UTXO>,
    /// Deposits already imported
    pub deposits: Vec<Txid>,
}

impl OfflineLedger {
    pub fn balance(&self) -> u64 {
        self.available.values().map(|u| u.output.value).sum()
    }

    fn add_outputs_owned_by(
        &mut self,
        transaction: &Transaction,
        ovk: &PublicKey,
    ) {
        for utxo in transaction.new_utxos() {
            if &utxo.output.owner == ovk {
                self.available.insert(utxo.outpoint, utxo);
            }
        }
    }

    pub fn apply(
        &mut self,
        entry: &LocalEntry,
        ovk: &PublicKey,
        network_keys: &[NetworkKeyRecord],
    ) -> Result<(), String> {
        match entry {
            LocalEntry::Deposit {
                deposit,
                authorization,
            } => {
                let txid = deposit.txid();
                if !authorization.verify(network_keys) {
                    return Err(
                        "Deposit without a valid network authorization".into(),
                    );
                }
                if authorization.deposit_txid != txid
                    || deposit.deposited_utxo().as_ref()
                        != Some(&authorization.coin)
                    || &authorization.ovk != ovk
                {
                    return Err(
                        "Authorization doesn't match the deposit".into()
                    );
                }
                if self.deposits.contains(&txid) {
                    return Err("Deposit imported twice".into());
                }
                self.deposits.push(txid);
                self.available.insert(
                    authorization.coin.outpoint,
                    authorization.coin.clone(),
                );
            }
            LocalEntry::Sent {
                transaction,
                receiver,
                ..
            } => {
                let mut spent = Vec::new();
                for input in &transaction.inputs {
                    match self.available.remove(&input.prev) {
                        Some(utxo) => spent.push(utxo),
                        None => {
                            return Err(format!(
                                "Payment spends {} which is not available (double spend)",
                                input.prev
                            ))
                        }
                    }
                }
                self.pending.insert(
                    transaction.txid(),
                    (transaction.clone(), receiver.clone(), spent),
                );
            }
            LocalEntry::SentResult { txid, response } => {
                let (transaction, receiver, spent) = self
                    .pending
                    .remove(txid)
                    .ok_or("Answer to a payment that was never sent")?;
                if response.txid != *txid || !response.verify(&receiver) {
                    return Err(
                        "Answer not signed by the payment's receiver".into()
                    );
                }
                match response.result {
                    PaymentResult::Success => {
                        self.add_outputs_owned_by(&transaction, ovk)
                    }
                    PaymentResult::Error(_) => {
                        for utxo in spent {
                            self.available.insert(utxo.outpoint, utxo);
                        }
                    }
                }
            }
            LocalEntry::Received {
                offer, accepted, ..
            } => {
                if *accepted {
                    self.add_outputs_owned_by(&offer.transaction, ovk);
                }
            }
            LocalEntry::ResyncRequested => {
                self.released.append(&mut self.available);
            }
        }
        Ok(())
    }
}
