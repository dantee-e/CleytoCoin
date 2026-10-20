use serde::{Deserialize, Serialize};

use super::Txid;
use crate::chain::utxo::{PublicKey, UTXO};
use crate::dtss;

/// A CVR: the verifying key of one epoch of the CAR, published in a block once the DKG between
/// `participants` finishes. Offline wallets keep a copy of these to check deposits.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct NetworkKeyRecord {
    /// Position of the key in the chain's list of keys
    pub epoch: u64,
    /// Serialized FROST verifying key
    pub verifying_key: Vec<u8>,
    /// Nodes holding a share, sorted
    pub participants: Vec<PublicKey>,
    pub threshold: u16,
}

/// σ_rede(txd): the network's signature, made with the CAR, authorizing the coins frozen by a
/// deposit to be spent offline by `ovk`. It is the zero valued "transaction" from the CVR to the
/// offline wallet of the proposal, published in a block.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct DepositAuthorization {
    pub deposit_txid: Txid,
    pub ovk: PublicKey,
    /// The frozen output of the deposit
    pub coin: UTXO,
    pub epoch: u64,
    #[serde(default)]
    pub signature: Vec<u8>,
}

impl DepositAuthorization {
    pub fn unsigned(
        deposit_txid: Txid,
        ovk: PublicKey,
        coin: UTXO,
        epoch: u64,
    ) -> Self {
        Self {
            deposit_txid,
            ovk,
            coin,
            epoch,
            signature: Vec::new(),
        }
    }

    /// What the CAR signs
    pub fn message(&self) -> Vec<u8> {
        let mut message = b"CLEYTOCOIN_DEPOSIT_AUTHORIZATION_V1".to_vec();
        message.extend(self.deposit_txid);
        message.extend((self.ovk.0.len() as u64).to_be_bytes());
        message.extend(&self.ovk.0);
        message.extend(self.coin.outpoint.txid);
        message.extend(self.coin.outpoint.vout.to_be_bytes());
        message.extend(self.coin.output.value.to_be_bytes());
        message.extend(self.epoch.to_be_bytes());
        message
    }

    /// Whether the signature is valid for the key of its epoch among `keys`
    pub fn verify(&self, keys: &[NetworkKeyRecord]) -> bool {
        keys.iter()
            .find(|key| key.epoch == self.epoch)
            .is_some_and(|key| {
                dtss::verify(
                    &key.verifying_key,
                    &self.message(),
                    &self.signature,
                )
            })
            && self.coin.outpoint.txid == self.deposit_txid
            && self.coin.output.owner == self.ovk
    }
}
