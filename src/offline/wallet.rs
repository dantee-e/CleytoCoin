//! Offline wallet: the TEE plus the local chain it signs, kept in the untrusted environment
//! (ANC). Every operation goes through the TEE, which returns the block to append to the ANC.

use std::path::Path;

use super::authorization::{DepositAuthorization, NetworkKeyRecord};
use super::local_chain::LocalChain;
use super::protocol::{PaymentOffer, PaymentRequest, PaymentResponse};
use super::resync::ResyncRecord;
use super::tee::Tee;
use crate::chain::transaction::Transaction;
use crate::chain::utxo::{
    PublicKey, TransactionInput, TransactionOutput, UTXO,
};
use crate::chain::wallet::WalletPK;
use crate::error_handling::{CleytoResult, TransactionError};

const SEALED_FILE: &str = "tee.sealed";
const ANC_FILE: &str = "local_chain.json";

pub struct OfflineWallet {
    tee: Tee,
    /// Local blockchain, stored outside the TEE
    pub anc: LocalChain,
}

impl OfflineWallet {
    pub fn new() -> Self {
        Self {
            tee: Tee::new(),
            anc: LocalChain::default(),
        }
    }

    pub fn load(dir: &Path) -> CleytoResult<Self> {
        let tee = Tee::unseal(&std::fs::read(dir.join(SEALED_FILE))?)?;
        let anc = serde_json::from_slice(&std::fs::read(dir.join(ANC_FILE))?)?;
        Ok(Self { tee, anc })
    }

    pub fn save(&self, dir: &Path) -> CleytoResult<()> {
        std::fs::create_dir_all(dir)?;
        std::fs::write(dir.join(SEALED_FILE), self.tee.seal())?;
        std::fs::write(
            dir.join(ANC_FILE),
            serde_json::to_vec_pretty(&self.anc)?,
        )?;
        Ok(())
    }

    pub fn tee(&self) -> &Tee {
        &self.tee
    }

    /// The key deposits must be sent to
    pub fn ovk(&self) -> PublicKey {
        self.tee.ovk()
    }

    pub fn balance(&self) -> u64 {
        self.tee.balance()
    }

    pub fn trust_network_keys(&mut self, keys: Vec<NetworkKeyRecord>) {
        self.tee.trust_network_keys(keys);
    }

    /// Step 1 of the deposit, done with the user's online key: a deposit of `amount` to this
    /// wallet spending `coins`, with the change going back to the online key
    pub fn deposit_transaction(
        &self,
        online_key: &WalletPK,
        coins: &[UTXO],
        amount: u64,
    ) -> CleytoResult<Transaction> {
        let total: u64 = coins.iter().map(|c| c.output.value).sum();
        let change = total
            .checked_sub(amount)
            .ok_or(TransactionError::InsufficientFunds)?;
        let change_outputs = if change > 0 {
            vec![TransactionOutput::new(change, online_key.public_wallet())]
        } else {
            Vec::new()
        };
        let mut deposit = Transaction::new_deposit(
            TransactionInput::from_utxos(coins),
            self.ovk(),
            amount,
            change_outputs,
        )?;
        online_key.sign_all_owned_inputs_in_transaction(&mut deposit, coins)?;
        Ok(deposit)
    }

    /// Step 4 of the deposit: stores the network's authorization
    pub fn import_deposit(
        &mut self,
        deposit: Transaction,
        authorization: DepositAuthorization,
    ) -> CleytoResult<()> {
        let block =
            self.tee.import_deposit(deposit, authorization, &self.anc)?;
        self.anc.blocks.push(block);
        Ok(())
    }

    /// Receiver, step 1
    pub fn request_payment(&mut self, amount: u64) -> PaymentRequest {
        self.tee.payment_request(amount)
    }

    /// Sender, step 2
    pub fn pay(
        &mut self,
        request: &PaymentRequest,
    ) -> CleytoResult<PaymentOffer> {
        let (block, offer) = self.tee.create_payment(request, &self.anc)?;
        self.anc.blocks.push(block);
        Ok(offer)
    }

    /// Receiver, step 4
    pub fn receive(
        &mut self,
        offer: PaymentOffer,
    ) -> CleytoResult<PaymentResponse> {
        let (block, response) = self.tee.accept_payment(offer, &self.anc)?;
        self.anc.blocks.push(block);
        Ok(response)
    }

    /// Sender, after the receiver's answer
    pub fn finish_payment(
        &mut self,
        response: PaymentResponse,
    ) -> CleytoResult<()> {
        let block = self.tee.finish_payment(response, &self.anc)?;
        self.anc.blocks.push(block);
        Ok(())
    }

    /// Stops offline use of the current coins and returns what is submitted to the network
    pub fn resync_record(&mut self) -> CleytoResult<ResyncRecord> {
        let block = self.tee.request_resync(&self.anc)?;
        self.anc.blocks.push(block);
        Ok(ResyncRecord {
            attestation: self.tee.attestation().clone(),
            chain: self.anc.clone(),
        })
    }

    /// Online transaction moving the coins released by the network to `to`
    pub fn withdraw(&self, to: PublicKey) -> CleytoResult<Transaction> {
        self.tee.withdraw(to)
    }
}

impl Default for OfflineWallet {
    fn default() -> Self {
        Self::new()
    }
}
