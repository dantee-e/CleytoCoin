//! What the chain remembers about offline payments.
//!
//! `OfflineState` is the offline half of the network's chain state: which coins are frozen for
//! offline use, which deposits exist and whether the network already authorized them, the CVRs
//! of past DKGs, and which wallets resynchronized or were caught tampering. Every block also
//! carries an `OfflineBlockData` — the offline events mined together with its transactions —
//! which `chain::apply_offline_data` folds into this state.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use serde::{Deserialize, Serialize};

use super::authorization::{DepositAuthorization, NetworkKeyRecord};
use super::resync::ResyncRecord;
use super::Txid;
use crate::chain::transaction::Transaction;
use crate::chain::utils::{
    DEPOSIT_CONFIRMATIONS, MIN_BLOCKS_TO_BE_ELIGIBLE, MIN_NODES_FOR_CAR,
};
use crate::chain::utxo::{OutPoint, PublicKey, UTXO};
use crate::error_handling::TransactionError;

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
}
