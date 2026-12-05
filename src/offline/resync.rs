//! How the network checks a wallet's local chain and settles its payments.
//!
//! A resynchronization is a `ResyncRecord` (the wallet's attestation and its local chain)
//! published in a block. Applying it, every node:
//! 1. checks the integrity of the local chain (σ_carteira(bloco) of every block);
//! 2. settles each payment of the chain: if the receiver didn't submit it yet it is settled now,
//!    if it did, nothing changes (both versions are the same transaction);
//! 3. on evidence of tampering (an unauthorized deposit, a coin spent twice) the wallet is marked
//!    as disputed and its coins stay frozen;
//! 4. otherwise the wallet's frozen coins are released for online use, except the inputs of
//!    payments still waiting for an answer.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use super::attestation::TeeAttestation;
use super::local_chain::{LocalChain, LocalEntry};
use super::state::OfflineState;
use super::Txid;
use crate::chain::transaction::Transaction;
use crate::chain::utxo::{OutPoint, PublicKey, UtxoSet};

/// How many levels of payments received offline are followed when settling (a payment whose
/// coins came from another offline payment, and so on)
const MAX_SETTLEMENT_DEPTH: usize = 32;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ResyncRecord {
    pub attestation: TeeAttestation,
    pub chain: LocalChain,
}

impl OfflineState {
    /// Checks and applies a resynchronization. Errors only if the record itself is invalid
    /// (not a genuine TEE, broken chain, replay); problems with the payments in it mark the
    /// wallet as disputed instead.
    pub fn settle_resync(
        &mut self,
        record: &ResyncRecord,
        utxos: &mut UtxoSet,
    ) -> Result<(), String> {
        if !record.attestation.verify() {
            return Err(
                "Resynchronization from a wallet that is not a genuine TEE"
                    .into(),
            );
        }
        let ovk = &record.attestation.ovk;
        record.chain.verify(ovk)?;
        if !matches!(
            record.chain.blocks.last().map(|b| &b.entry),
            Some(LocalEntry::ResyncRequested)
        ) {
            return Err(
                "The local chain must end with the resynchronization request"
                    .into(),
            );
        }
        let theta = record.chain.theta();
        if self
            .resynced_theta
            .get(ovk)
            .is_some_and(|last| *last >= theta)
        {
            return Err("Resynchronization already processed".into());
        }

        let mut disputed = false;
        let mut pending_inputs = BTreeSet::new();
        self.settle_chain(
            &record.chain,
            utxos,
            &mut disputed,
            &mut pending_inputs,
            0,
        )?;

        self.resynced_theta.insert(ovk.clone(), theta);
        if disputed || self.disputed.contains(ovk) {
            self.disputed.insert(ovk.clone());
        } else {
            self.frozen.retain(|outpoint, owner| {
                owner != ovk || pending_inputs.contains(outpoint)
            });
        }
        Ok(())
    }

    fn settle_chain(
        &mut self,
        chain: &LocalChain,
        utxos: &mut UtxoSet,
        disputed: &mut bool,
        pending_inputs: &mut BTreeSet<OutPoint>,
        depth: usize,
    ) -> Result<(), String> {
        if depth > MAX_SETTLEMENT_DEPTH {
            return Err("Offline payments nested too deep".into());
        }

        let mut sent: BTreeMap<Txid, (Transaction, PublicKey)> =
            BTreeMap::new();
        for block in &chain.blocks {
            match &block.entry {
                LocalEntry::Deposit {
                    deposit,
                    authorization,
                } => {
                    if self.authorizations.get(&deposit.txid())
                        != Some(authorization)
                    {
                        *disputed = true;
                    }
                }
                LocalEntry::Sent {
                    transaction,
                    receiver,
                    ..
                } => {
                    sent.insert(
                        transaction.txid(),
                        (transaction.clone(), receiver.clone()),
                    );
                }
                LocalEntry::SentResult { txid, response } => {
                    if let Some((transaction, receiver)) = sent.remove(txid) {
                        if !response.verify(&receiver) {
                            *disputed = true;
                        } else if response.is_success() {
                            self.settle_transaction(
                                &transaction,
                                utxos,
                                disputed,
                            );
                        }
                    }
                }
                LocalEntry::Received {
                    offer,
                    accepted: true,
                    ..
                } => {
                    let sender = &offer.sender.ovk;
                    if !offer.sender.verify()
                        || offer.sender_chain.verify(sender).is_err()
                    {
                        *disputed = true;
                        continue;
                    }
                    // The sender's history first: the coins it paid with may come from
                    // payments not settled yet
                    self.settle_chain(
                        &offer.sender_chain,
                        utxos,
                        disputed,
                        &mut BTreeSet::new(),
                        depth + 1,
                    )?;
                    self.settle_transaction(
                        &offer.transaction,
                        utxos,
                        disputed,
                    );
                }
                LocalEntry::Received { .. } | LocalEntry::ResyncRequested => {}
            }
        }

        // Payments without an answer keep their inputs frozen
        for (transaction, _) in sent.values() {
            pending_inputs
                .extend(transaction.inputs.iter().map(|input| input.prev));
        }
        Ok(())
    }

    fn settle_transaction(
        &mut self,
        transaction: &Transaction,
        utxos: &mut UtxoSet,
        disputed: &mut bool,
    ) {
        let txid = transaction.txid();
        if self.settled.contains(&txid) {
            // Already settled by the other side of the payment
            return;
        }
        let inputs_frozen = transaction
            .inputs
            .iter()
            .all(|input| self.frozen.contains_key(&input.prev));
        if !transaction.offline
            || !inputs_frozen
            || transaction.verify(utxos).is_err()
        {
            // e.g. a coin spent twice: one of the payments can't be settled
            *disputed = true;
            return;
        }

        for input in &transaction.inputs {
            self.frozen.remove(&input.prev);
        }
        utxos.apply(transaction);
        for utxo in transaction.new_utxos() {
            self.frozen.insert(utxo.outpoint, utxo.output.owner);
        }
        self.settled.insert(txid);
    }
}
