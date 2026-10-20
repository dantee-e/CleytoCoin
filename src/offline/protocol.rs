//! Messages of the offline payment protocol:
//!
//! 1. The receiver sends a nonce δ to the sender (`PaymentRequest`, which also carries the
//!    receiver's attestation and the amount asked)
//! 2. The sender answers with the signed transaction, its local chain, its counter θ and
//!    σ_sender(θ, δ) (`PaymentOffer`). The inputs stay frozen in its TEE.
//! 3. The receiver checks it and answers with a signed M_sucesso or M_erro (`PaymentResponse`)
//! 4. The sender's TEE releases or spends the inputs accordingly

use serde::{Deserialize, Serialize};

use super::attestation::TeeAttestation;
use super::authorization::DepositAuthorization;
use super::local_chain::LocalChain;
use super::Txid;
use crate::chain::transaction::Transaction;
use crate::chain::utxo::PublicKey;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct PaymentRequest {
    pub nonce: [u8; 32],
    pub amount: u64,
    pub receiver: TeeAttestation,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct PaymentOffer {
    pub transaction: Transaction,
    /// σ_tx: the network authorizations of the coins the sender deposited
    pub authorizations: Vec<DepositAuthorization>,
    pub sender: TeeAttestation,
    /// Copy of the sender's local chain, ending with the block of this payment
    pub sender_chain: LocalChain,
    pub theta: u64,
    pub nonce: [u8; 32],
    /// σ_sender(θ_sender, δ)
    pub theta_signature: Vec<u8>,
}

impl PaymentOffer {
    pub fn theta_message(theta: u64, nonce: &[u8; 32]) -> Vec<u8> {
        let mut message = b"CLEYTOCOIN_OFFLINE_THETA_V1".to_vec();
        message.extend(theta.to_be_bytes());
        message.extend(nonce);
        message
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum PaymentResult {
    /// M_sucesso
    Success,
    /// M_erro, with the reason
    Error(String),
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct PaymentResponse {
    pub txid: Txid,
    pub nonce: [u8; 32],
    pub result: PaymentResult,
    /// σ_receiver(M)
    pub signature: Vec<u8>,
}

impl PaymentResponse {
    pub fn message(
        txid: &Txid,
        nonce: &[u8; 32],
        result: &PaymentResult,
    ) -> Vec<u8> {
        let mut message = b"CLEYTOCOIN_OFFLINE_RESPONSE_V1".to_vec();
        message.extend(txid);
        message.extend(nonce);
        message.extend(serde_json::to_vec(result).expect("Can't fail"));
        message
    }

    pub fn verify(&self, receiver: &PublicKey) -> bool {
        receiver
            .verify(
                &Self::message(&self.txid, &self.nonce, &self.result),
                &self.signature,
            )
            .unwrap_or(false)
    }

    pub fn is_success(&self) -> bool {
        self.result == PaymentResult::Success
    }
}
