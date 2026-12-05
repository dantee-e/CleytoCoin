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
use super::protocol::PaymentOffer;
use super::state::OfflineState;
use super::Txid;
use crate::chain::transaction::Transaction;
use crate::chain::utxo::{OutPoint, PublicKey, UtxoSet};

/// Ceiling of the histories nested inside a resynchronization: a payment this wallet received
/// carries the sender's history, whose own received payments carry other histories, and so on.
/// A genuine wallet nests a handful of levels at most; without a ceiling a malicious wallet
/// could make every node walk a chain of histories without end.
const MAX_SETTLEMENT_DEPTH: usize = 32;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ResyncRecord {
    pub attestation: TeeAttestation,
    pub chain: LocalChain,
}

/// What settling one wallet's history found
#[derive(Default)]
struct Settlement {
    /// Evidence of tampering found anywhere in the walk
    disputed: bool,
    /// Inputs of payments that left without an answer, they stay frozen
    pending_inputs: BTreeSet<OutPoint>,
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
        let theta = self.check_resync_record(record)?;
        let mut settlement = Settlement::default();
        self.settle_history(&record.chain, utxos, &mut settlement, 0)?;
        self.conclude_resync(&record.attestation.ovk, theta, &settlement);
        Ok(())
    }

    /// The record must be a genuine TEE's local chain, ending with the resynchronization
    /// request, and newer than the last one of the same wallet. Returns its counter θ.
    fn check_resync_record(
        &self,
        record: &ResyncRecord,
    ) -> Result<u64, String> {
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
        Ok(theta)
    }

    /// Walks one wallet's history, settling its deposits and payments in order. Payments sent
    /// wait for the answer of the receiver before their coins are actually spent; payments
    /// received are settled together with the sender's history that justifies their coins.
    /// Anything inconsistent marks the wallet as disputed, nothing is left behind.
    fn settle_history(
        &mut self,
        chain: &LocalChain,
        utxos: &mut UtxoSet,
        settlement: &mut Settlement,
        depth: usize,
    ) -> Result<(), String> {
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
                        settlement.disputed = true;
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
                            settlement.disputed = true;
                        } else if response.is_success() {
                            self.settle_transaction(
                                &transaction,
                                utxos,
                                settlement,
                            );
                        }
                    }
                }
                LocalEntry::Received {
                    offer,
                    accepted: true,
                    ..
                } => {
                    self.settle_received_payment(
                        offer, utxos, settlement, depth,
                    )?;
                }
                LocalEntry::Received { .. } | LocalEntry::ResyncRequested => {}
            }
        }

        // Payments that left without an answer keep their inputs frozen
        for (transaction, _) in sent.values() {
            settlement
                .pending_inputs
                .extend(transaction.inputs.iter().map(|input| input.prev));
        }
        Ok(())
    }

    /// Settles a payment the wallet received: the coins it was paid with may come from offline
    /// payments nobody settled yet, so the offer carries the sender's whole history, which is
    /// settled first — recursively, because the sender may have received its coins offline too.
    /// The depth limit keeps a malicious wallet from nesting histories without end.
    fn settle_received_payment(
        &mut self,
        offer: &PaymentOffer,
        utxos: &mut UtxoSet,
        settlement: &mut Settlement,
        depth: usize,
    ) -> Result<(), String> {
        if depth >= MAX_SETTLEMENT_DEPTH {
            return Err("Offline payments nested too deep".into());
        }
        let sender = &offer.sender.ovk;
        if !offer.sender.verify() || offer.sender_chain.verify(sender).is_err()
        {
            settlement.disputed = true;
            return Ok(());
        }
        let mut sender_settlement = Settlement::default();
        self.settle_history(
            &offer.sender_chain,
            utxos,
            &mut sender_settlement,
            depth + 1,
        )?;
        // Only the tampering verdict carries over: the sender's payments without an answer
        // are handled by the sender's own resynchronization
        settlement.disputed |= sender_settlement.disputed;
        self.settle_transaction(&offer.transaction, utxos, settlement);
        Ok(())
    }

    /// Spends the inputs of an offline payment on the chain and freezes its fresh outputs,
    /// once per transaction: the sender's and the receiver's copies converge on the same
    /// settlement. A payment that doesn't check out marks the wallet as disputed.
    fn settle_transaction(
        &mut self,
        transaction: &Transaction,
        utxos: &mut UtxoSet,
        settlement: &mut Settlement,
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
            settlement.disputed = true;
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

    /// Concludes the resynchronization: θ is recorded, a disputed wallet (or one that already
    /// was) keeps its coins frozen, a clean wallet gets them back — except the inputs of
    /// payments still waiting for an answer.
    fn conclude_resync(
        &mut self,
        ovk: &PublicKey,
        theta: u64,
        settlement: &Settlement,
    ) {
        self.resynced_theta.insert(ovk.clone(), theta);
        if settlement.disputed || self.disputed.contains(ovk) {
            self.disputed.insert(ovk.clone());
        } else {
            self.frozen.retain(|outpoint, owner| {
                owner != ovk || settlement.pending_inputs.contains(outpoint)
            });
        }
    }
}
