//! Network side of the offline payments: the state the chain keeps about them (frozen coins,
//! deposits, authorizations, CVRs) and the resynchronization of offline wallets.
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

use std::collections::{BTreeMap, BTreeSet, HashMap};

use serde::{Deserialize, Serialize};

use super::attestation::TeeAttestation;
use super::authorization::{DepositAuthorization, NetworkKeyRecord};
use super::local_chain::{LocalChain, LocalEntry};
use super::Txid;
use crate::chain::transaction::Transaction;
use crate::chain::utils::{
    DEPOSIT_CONFIRMATIONS, MIN_BLOCKS_TO_BE_ELIGIBLE, MIN_NODES_FOR_CAR,
};
use crate::chain::utxo::{OutPoint, PublicKey, UtxoSet, UTXO};
use crate::error_handling::TransactionError;

/// How many levels of payments received offline are followed when settling (a payment whose
/// coins came from another offline payment, and so on)
const MAX_SETTLEMENT_DEPTH: usize = 32;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ResyncRecord {
    pub attestation: TeeAttestation,
    pub chain: LocalChain,
}

/// The offline part of a block, mined together with its transactions
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct OfflineBlockData {
    /// CVRs of DKGs that finished
    pub network_keys: Vec<NetworkKeyRecord>,
    /// σ_rede(txd) of deposits with enough confirmations
    pub authorizations: Vec<DepositAuthorization>,
    pub resyncs: Vec<ResyncRecord>,
}

impl OfflineBlockData {
    pub fn is_empty(&self) -> bool {
        self.network_keys.is_empty()
            && self.authorizations.is_empty()
            && self.resyncs.is_empty()
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct PendingDeposit {
    pub height: u64,
    pub coin: UTXO,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct OfflineState {
    /// Coins that can only be spent offline, by their offline wallet
    #[serde(with = "super::serde_map")]
    pub frozen: BTreeMap<OutPoint, PublicKey>,
    /// Every deposit, by txid
    #[serde(with = "super::serde_map")]
    pub deposits: BTreeMap<Txid, PendingDeposit>,
    #[serde(with = "super::serde_map")]
    pub authorizations: BTreeMap<Txid, DepositAuthorization>,
    pub network_keys: Vec<NetworkKeyRecord>,
    /// Offline payments already on the chain
    pub settled: BTreeSet<Txid>,
    /// Wallets with evidence of tampering, their coins stay frozen
    pub disputed: BTreeSet<PublicKey>,
    /// θ of the last resynchronization of each wallet, older ones are replays
    #[serde(with = "super::serde_map")]
    pub resynced_theta: BTreeMap<PublicKey, u64>,
}

impl OfflineState {
    pub fn latest_network_key(&self) -> Option<&NetworkKeyRecord> {
        self.network_keys.last()
    }

    /// Deposits with enough confirmations at `height` and no authorization yet
    pub fn deposits_to_authorize(
        &self,
        height: u64,
    ) -> Vec<(Txid, PendingDeposit)> {
        self.deposits
            .iter()
            .filter(|(txid, deposit)| {
                deposit.height + DEPOSIT_CONFIRMATIONS <= height
                    && !self.authorizations.contains_key(*txid)
            })
            .map(|(txid, deposit)| (*txid, deposit.clone()))
            .collect()
    }

    /// Offline rules for a transaction going through the pool or a block
    pub fn check_transaction(
        &self,
        transaction: &Transaction,
    ) -> Result<(), TransactionError> {
        if transaction.offline {
            return Err(TransactionError::OfflineTransactionOutsideResync);
        }
        if transaction
            .inputs
            .iter()
            .any(|input| self.frozen.contains_key(&input.prev))
        {
            return Err(TransactionError::FrozenUtxo);
        }
        if transaction.deposit
            && transaction.outputs.first().is_none_or(|o| o.value == 0)
        {
            return Err(TransactionError::InvalidDeposit);
        }
        Ok(())
    }

    /// Updates the offline state with a transaction of a block at `height`
    pub fn apply_transaction(
        &mut self,
        transaction: &Transaction,
        height: u64,
    ) {
        for input in &transaction.inputs {
            self.frozen.remove(&input.prev);
        }
        if let Some(coin) = transaction.deposited_utxo() {
            self.frozen.insert(coin.outpoint, coin.output.owner.clone());
            self.deposits
                .insert(transaction.txid(), PendingDeposit { height, coin });
        }
    }

    /// A new CVR must be the next epoch, from enough nodes that mined blocks of the chain
    pub fn check_network_key(
        &self,
        record: &NetworkKeyRecord,
        mined: &HashMap<PublicKey, usize>,
    ) -> Result<(), String> {
        if record.epoch != self.network_keys.len() as u64 {
            return Err(format!(
                "Network key of epoch {} out of order",
                record.epoch
            ));
        }
        let n = record.participants.len();
        if n < MIN_NODES_FOR_CAR
            || record.threshold as usize > n
            || record.threshold < 2
        {
            return Err("Network key with an invalid (t, n)".into());
        }
        if record.participants.iter().any(|key| {
            mined.get(key).copied().unwrap_or(0) < MIN_BLOCKS_TO_BE_ELIGIBLE
        }) {
            return Err(
                "Network key with a participant that is not eligible".into()
            );
        }
        if frost_ed25519::VerifyingKey::deserialize(&record.verifying_key)
            .is_err()
        {
            return Err("Malformed network key".into());
        }
        Ok(())
    }

    pub fn check_authorization(
        &self,
        authorization: &DepositAuthorization,
        height: u64,
    ) -> Result<(), String> {
        let deposit = self
            .deposits
            .get(&authorization.deposit_txid)
            .ok_or("Authorization of an unknown deposit")?;
        if deposit.height + DEPOSIT_CONFIRMATIONS > height {
            return Err(
                "Authorization of a deposit without enough confirmations"
                    .into(),
            );
        }
        if self
            .authorizations
            .contains_key(&authorization.deposit_txid)
        {
            return Err("Deposit already authorized".into());
        }
        if deposit.coin != authorization.coin
            || deposit.coin.output.owner != authorization.ovk
        {
            return Err("Authorization doesn't match the deposit".into());
        }
        if !authorization.verify(&self.network_keys) {
            return Err("Authorization not signed by the network".into());
        }
        Ok(())
    }

    pub fn apply_authorization(&mut self, authorization: DepositAuthorization) {
        self.authorizations
            .insert(authorization.deposit_txid, authorization);
    }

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
