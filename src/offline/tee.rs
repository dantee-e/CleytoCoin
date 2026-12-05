//! Simulated Trusted Execution Environment of an offline wallet.
//!
//! Everything here is supposed to run inside the TEE: the offline signing key (osk) is created
//! here and never leaves, and only the operations of the offline protocol can use it. The
//! counter θ and the hash of the last block of the local chain are kept here too, so a
//! tampered ANC is detected. The state is persisted with `seal`/`unseal`, standing for the
//! sealing operation of a real TEE (which encrypts it with a key bound to the hardware).

use std::collections::BTreeMap;

use openssl::pkey::PKey;
use serde::{Deserialize, Serialize};

use super::attestation::TeeAttestation;
use super::authorization::{DepositAuthorization, NetworkKeyRecord};
use super::ledger::OfflineLedger;
use super::local_chain::{LocalBlock, LocalChain, LocalEntry};
use super::protocol::{
    PaymentOffer, PaymentRequest, PaymentResponse, PaymentResult,
};
use crate::chain::transaction::Transaction;
use crate::chain::utxo::{
    PublicKey, TransactionInput, TransactionOutput, UtxoSet, UTXO,
};
use crate::chain::wallet::{Wallet, WalletPK};
use crate::error_handling::{CleytoResult, CleytonError};

fn offline_error(e: impl ToString) -> CleytonError {
    CleytonError::OfflineError(e.to_string())
}

mod pem_key {
    use super::*;
    use serde::{Deserializer, Serializer};

    pub fn serialize<S: Serializer>(
        key: &WalletPK,
        s: S,
    ) -> Result<S::Ok, S::Error> {
        s.serialize_bytes(&key.to_pem())
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        d: D,
    ) -> Result<WalletPK, D::Error> {
        let pem = Vec::<u8>::deserialize(d)?;
        PKey::private_key_from_pem(&pem)
            .map(WalletPK::from)
            .map_err(serde::de::Error::custom)
    }
}

#[derive(Serialize, Deserialize)]
pub struct Tee {
    #[serde(with = "pem_key")]
    osk: WalletPK,
    attestation: TeeAttestation,
    /// θ, number of operations (blocks of the local chain)
    theta: u64,
    /// Hash of the last block of the local chain
    head: [u8; 32],
    /// Copies of the CVRs, to check deposits and the coins of other wallets
    network_keys: Vec<NetworkKeyRecord>,
    ledger: OfflineLedger,
    /// Nonces δ given to senders and not used yet, with the amount asked
    #[serde(with = "super::serde_map")]
    outstanding_nonces: BTreeMap<[u8; 32], u64>,
}

impl Tee {
    /// Creates the key pair (osk, ovk) inside the TEE
    pub fn new() -> Self {
        let (wallet, osk) = Wallet::new();
        Self {
            osk,
            attestation: TeeAttestation::attest(wallet.to_public_key()),
            theta: 0,
            head: [0; 32],
            network_keys: Vec::new(),
            ledger: OfflineLedger::default(),
            outstanding_nonces: BTreeMap::new(),
        }
    }

    pub fn seal(&self) -> Vec<u8> {
        serde_json::to_vec(self).expect("TEE state serialization can't fail")
    }

    pub fn unseal(sealed: &[u8]) -> CleytoResult<Self> {
        Ok(serde_json::from_slice(sealed)?)
    }

    pub fn ovk(&self) -> PublicKey {
        self.attestation.ovk.clone()
    }

    pub fn attestation(&self) -> &TeeAttestation {
        &self.attestation
    }

    pub fn theta(&self) -> u64 {
        self.theta
    }

    pub fn network_keys(&self) -> &[NetworkKeyRecord] {
        &self.network_keys
    }

    /// Coins spendable offline
    pub fn balance(&self) -> u64 {
        self.ledger.balance()
    }

    pub fn ledger(&self) -> &OfflineLedger {
        &self.ledger
    }

    /// Stores the CVRs published by the network. They are trusted, as the operations of the
    /// online network are (assumption 3 of the proposal).
    pub fn trust_network_keys(&mut self, keys: Vec<NetworkKeyRecord>) {
        for key in keys {
            if !self
                .network_keys
                .iter()
                .any(|known| known.epoch == key.epoch)
            {
                self.network_keys.push(key);
            }
        }
        self.network_keys.sort_by_key(|key| key.epoch);
    }

    /// The ANC must be exactly the chain this TEE signed
    fn check_anc(&self, anc: &LocalChain) -> CleytoResult<()> {
        if anc.theta() != self.theta || anc.last_hash() != self.head {
            return Err(offline_error(
                "The local chain doesn't match the TEE's records, it was tampered with",
            ));
        }
        Ok(())
    }

    /// Signs a new block of the local chain and updates θ
    fn append(&mut self, entry: LocalEntry) -> CleytoResult<LocalBlock> {
        let ovk = self.ovk();
        self.ledger
            .apply(&entry, &ovk, &self.network_keys)
            .map_err(offline_error)?;

        let index = self.theta + 1;
        let hash = LocalBlock::hash_of(index, &self.head, &entry);
        let signature = self.osk.sign(&hash)?;
        let block = LocalBlock {
            index,
            previous_hash: self.head,
            entry,
            signature,
        };
        self.theta = index;
        self.head = hash;
        Ok(block)
    }

    /// Step 4 of the deposit: stores the network's authorization of a deposit to this wallet
    pub fn import_deposit(
        &mut self,
        deposit: Transaction,
        authorization: DepositAuthorization,
        anc: &LocalChain,
    ) -> CleytoResult<LocalBlock> {
        self.check_anc(anc)?;
        // Checked before appending, apply would also catch it but the block would be wasted
        let mut check = self.ledger.clone();
        check
            .apply(
                &LocalEntry::Deposit {
                    deposit: deposit.clone(),
                    authorization: authorization.clone(),
                },
                &self.ovk(),
                &self.network_keys,
            )
            .map_err(offline_error)?;
        self.append(LocalEntry::Deposit {
            deposit,
            authorization,
        })
    }

    /// Step 1 of the protocol, on the receiver: a fresh nonce δ for the sender
    pub fn payment_request(&mut self, amount: u64) -> PaymentRequest {
        let nonce: [u8; 32] = rand::random();
        self.outstanding_nonces.insert(nonce, amount);
        PaymentRequest {
            nonce,
            amount,
            receiver: self.attestation.clone(),
        }
    }

    /// Step 2, on the sender: the signed payment. Its inputs stay frozen until the receiver's
    /// answer is given to `finish_payment`.
    pub fn create_payment(
        &mut self,
        request: &PaymentRequest,
        anc: &LocalChain,
    ) -> CleytoResult<(LocalBlock, PaymentOffer)> {
        self.check_anc(anc)?;
        if !request.receiver.verify() {
            return Err(offline_error("The receiver is not a genuine TEE"));
        }
        if request.amount == 0 {
            return Err(offline_error("Nothing to pay"));
        }

        // Biggest coins first
        let mut coins: Vec<UTXO> =
            self.ledger.available.values().cloned().collect();
        coins.sort_by_key(|coin| std::cmp::Reverse(coin.output.value));
        let mut selected = Vec::new();
        let mut total = 0;
        for coin in coins {
            if total >= request.amount {
                break;
            }
            total += coin.output.value;
            selected.push(coin);
        }
        if total < request.amount {
            return Err(offline_error("Insufficient offline funds"));
        }

        let ovk = self.ovk();
        let mut outputs = vec![TransactionOutput::new(
            request.amount,
            request.receiver.ovk.clone(),
        )];
        if total > request.amount {
            outputs.push(TransactionOutput::new(
                total - request.amount,
                ovk.clone(),
            ));
        }
        let mut transaction =
            Transaction::new(TransactionInput::from_utxos(&selected), outputs)?;
        transaction.offline = true;
        self.osk.sign_all_owned_inputs_in_transaction(
            &mut transaction,
            &selected,
        )?;

        let authorizations = anc
            .blocks
            .iter()
            .filter_map(|block| match &block.entry {
                LocalEntry::Deposit { authorization, .. } => {
                    Some(authorization.clone())
                }
                _ => None,
            })
            .collect();

        let block = self.append(LocalEntry::Sent {
            transaction: transaction.clone(),
            receiver: request.receiver.ovk.clone(),
            nonce: request.nonce,
        })?;

        let mut sender_chain = anc.clone();
        sender_chain.blocks.push(block.clone());
        let theta_signature = self
            .osk
            .sign(&PaymentOffer::theta_message(self.theta, &request.nonce))?;

        Ok((
            block,
            PaymentOffer {
                transaction,
                authorizations,
                sender: self.attestation.clone(),
                sender_chain,
                theta: self.theta,
                nonce: request.nonce,
                theta_signature,
            },
        ))
    }

    /// Checks an offer, returns why it is invalid
    fn check_offer(&self, offer: &PaymentOffer) -> Result<(), String> {
        let expected_amount = *self
            .outstanding_nonces
            .get(&offer.nonce)
            .ok_or("Unknown nonce, the offer may be a replay")?;

        if !offer.sender.verify() {
            return Err("The sender is not a genuine TEE".into());
        }
        let sender = &offer.sender.ovk;
        offer.sender_chain.verify(sender)?;

        // The counter must match the chain, and be signed together with our nonce
        if offer.theta != offer.sender_chain.theta() {
            return Err(
                "θ doesn't match the number of blocks of the chain".into()
            );
        }
        if !sender
            .verify(
                &PaymentOffer::theta_message(offer.theta, &offer.nonce),
                &offer.theta_signature,
            )
            .unwrap_or(false)
        {
            return Err("Invalid signature of θ and δ".into());
        }

        // The last block must be this payment, to us, with our nonce
        let (last, history) = offer
            .sender_chain
            .blocks
            .split_last()
            .ok_or("Empty sender chain")?;
        match &last.entry {
            LocalEntry::Sent {
                transaction,
                receiver,
                nonce,
            } if *transaction == offer.transaction
                && *receiver == self.ovk()
                && *nonce == offer.nonce => {}
            _ => {
                return Err(
                    "The sender's chain doesn't end with this payment".into()
                )
            }
        }

        // The coins must have been authorized by the network (CAR) at some point and not
        // been spent before
        let mut ledger = LocalChain {
            blocks: history.to_vec(),
        }
        .ledger(sender, &self.network_keys)?;
        let spent: Vec<UTXO> = offer
            .transaction
            .inputs
            .iter()
            .filter_map(|input| ledger.available.get(&input.prev).cloned())
            .collect();
        ledger.apply(&last.entry, sender, &self.network_keys)?;

        let transaction = &offer.transaction;
        if !transaction.offline || transaction.deposit {
            return Err("Not an offline payment".into());
        }
        let fee = transaction
            .verify(&UtxoSet::from(spent))
            .map_err(|e| e.to_string())?;
        if fee != 0 {
            return Err("Offline payments can't have fees".into());
        }

        let received: u64 = transaction
            .outputs
            .iter()
            .filter(|output| output.owner == self.ovk())
            .map(|output| output.value)
            .sum();
        if received < expected_amount {
            return Err(format!(
                "Pays {received}, {expected_amount} was asked"
            ));
        }
        Ok(())
    }

    /// Step 4, on the receiver: checks the offer and records it as accepted (M_sucesso) or as
    /// a failure (M_erro). The counter is increased either way.
    pub fn accept_payment(
        &mut self,
        offer: PaymentOffer,
        anc: &LocalChain,
    ) -> CleytoResult<(LocalBlock, PaymentResponse)> {
        self.check_anc(anc)?;
        let check = self.check_offer(&offer);
        // A nonce is only usable once, whatever the result
        self.outstanding_nonces.remove(&offer.nonce);

        let result = match &check {
            Ok(()) => PaymentResult::Success,
            Err(reason) => PaymentResult::Error(reason.clone()),
        };
        // The answer refers to the payment the sender's TEE signed, which is what the sender
        // waits for, even if the offer's transaction was altered on the way
        let txid = match offer.sender_chain.blocks.last().map(|b| &b.entry) {
            Some(LocalEntry::Sent { transaction, .. }) => transaction.txid(),
            _ => offer.transaction.txid(),
        };
        let nonce = offer.nonce;

        let block = self.append(LocalEntry::Received {
            offer: Box::new(offer),
            accepted: check.is_ok(),
            reason: check.err(),
        })?;

        let signature = self
            .osk
            .sign(&PaymentResponse::message(&txid, &nonce, &result))?;
        Ok((
            block,
            PaymentResponse {
                txid,
                nonce,
                result,
                signature,
            },
        ))
    }

    /// Back on the sender: the receiver's answer spends the frozen inputs (success) or
    /// releases them (error)
    pub fn finish_payment(
        &mut self,
        response: PaymentResponse,
        anc: &LocalChain,
    ) -> CleytoResult<LocalBlock> {
        self.check_anc(anc)?;
        self.append(LocalEntry::SentResult {
            txid: response.txid,
            response,
        })
    }

    /// Stops offline use of the current coins, so the network can release them online. The
    /// local chain, ending with this block, is what the wallet submits for resynchronization.
    pub fn request_resync(
        &mut self,
        anc: &LocalChain,
    ) -> CleytoResult<LocalBlock> {
        self.check_anc(anc)?;
        self.append(LocalEntry::ResyncRequested)
    }

    /// Normal (online) transaction moving every coin released by resynchronizations to `to`.
    /// The network only accepts it after it processed the resynchronization.
    pub fn withdraw(&self, to: PublicKey) -> CleytoResult<Transaction> {
        let coins: Vec<UTXO> = self.ledger.released.values().cloned().collect();
        if coins.is_empty() {
            return Err(offline_error(
                "No coins released by a resynchronization",
            ));
        }
        let total = coins.iter().map(|c| c.output.value).sum();
        let mut transaction = Transaction::new(
            TransactionInput::from_utxos(&coins),
            vec![TransactionOutput::new(total, to)],
        )?;
        self.osk
            .sign_all_owned_inputs_in_transaction(&mut transaction, &coins)?;
        Ok(transaction)
    }
}

impl Default for Tee {
    fn default() -> Self {
        Self::new()
    }
}
