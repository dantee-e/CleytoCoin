use std::net::SocketAddr;

use crate::chain::utxo::PublicKey;
use crate::chain::wallet::{Wallet, WalletPK};
use crate::node::ConnectedNodeInfo;

/// Key pair of the node. It identifies the node to the others, receives the coinbase of the
/// blocks it mines, signs its DTSS messages and receives the encrypted DTSS shares.
#[derive(Debug)]
pub struct NodeIdentity {
    pub(crate) key: WalletPK,
}

impl NodeIdentity {
    pub fn generate() -> Self {
        Self {
            key: Wallet::new().1,
        }
    }

    pub fn from_key(key: WalletPK) -> Self {
        Self { key }
    }

    /// DER of the public key, as used in outputs and in `Block::miner_key`
    pub fn public_key(&self) -> PublicKey {
        self.key.public_wallet().to_public_key()
    }

    /// PEM of the public key, as used in `ConnectedNodeInfo`
    pub fn public_pem(&self) -> Vec<u8> {
        self.key.public_wallet().to_pem()
    }

    pub fn info(&self, address: SocketAddr) -> ConnectedNodeInfo {
        ConnectedNodeInfo {
            public_key: self.public_pem(),
            address,
        }
    }

    pub fn sign(&self, data: &[u8]) -> Vec<u8> {
        self.key
            .sign(data)
            .expect("Failed to sign with the node key")
    }

    pub fn decrypt(&self, data: &[u8]) -> Option<Vec<u8>> {
        self.key.decrypt(data).ok()
    }
}

impl Default for NodeIdentity {
    fn default() -> Self {
        Self::generate()
    }
}
