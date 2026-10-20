//! The whole offline payment system, without the network: the CAR is created by a DKG between
//! three miners, a user deposits coins to an offline wallet, the network authorizes them, two
//! offline wallets pay each other, and they resynchronize.

use cleyto_coin::chain::block::Block;
use cleyto_coin::chain::testing::TEST_DIFFICULTY;
use cleyto_coin::chain::transaction::Transaction;
use cleyto_coin::chain::utils::{car_threshold, DEPOSIT_CONFIRMATIONS};
use cleyto_coin::chain::utxo::{PublicKey, TransactionOutput, UTXO};
use cleyto_coin::chain::wallet::{Wallet, WalletPK};
use cleyto_coin::chain::Chain;
use cleyto_coin::dtss::testing::{run_dkg_with, threshold_sign};
use cleyto_coin::dtss::verifying_key_bytes;
use cleyto_coin::error_handling::{CleytonError, TransactionError};
use cleyto_coin::offline::authorization::{
    DepositAuthorization, NetworkKeyRecord,
};
use cleyto_coin::offline::local_chain::LocalEntry;
use cleyto_coin::offline::protocol::PaymentResult;
use cleyto_coin::offline::resync::OfflineBlockData;
use cleyto_coin::offline::wallet::OfflineWallet;
use frost_ed25519::keys::{KeyPackage, PublicKeyPackage};

type Share = (PublicKey, KeyPackage, PublicKeyPackage);

struct Network {
    chain: Chain,
    miners: Vec<PublicKey>,
    shares: Vec<Share>,
}

impl Network {
    fn mine(
        &mut self,
        transactions: &[Transaction],
        offline: OfflineBlockData,
    ) -> Block {
        let miner =
            self.miners[self.chain.blocks.len() % self.miners.len()].clone();
        let mut block = Block::candidate(&self.chain, transactions, &miner);
        assert_eq!(
            block.transactions().len(),
            transactions.len() + 1,
            "a transaction was left out of the block"
        );
        block.set_offline_data(offline);
        let block = block.mine_block(self.chain.difficulty);
        self.chain.try_add_block(block.clone()).unwrap();
        block
    }

    fn mine_empty(&mut self, n: u64) {
        for _ in 0..n {
            self.mine(&[], OfflineBlockData::default());
        }
    }

    /// σ_rede(txd), signed by a threshold of the participants
    fn authorize(&self, deposit: &Transaction) -> DepositAuthorization {
        let mut authorization = DepositAuthorization::unsigned(
            deposit.txid(),
            deposit.outputs[0].owner.clone(),
            deposit.deposited_utxo().unwrap(),
            0,
        );
        let signers: Vec<&Share> = self
            .shares
            .iter()
            .take(car_threshold(self.shares.len()) as usize)
            .collect();
        authorization.signature =
            threshold_sign(&signers, &authorization.message()).unwrap();
        authorization
    }

    fn balance(&self, key: &PublicKey) -> u64 {
        UTXO::sum(&self.chain.utxos_owned_by(key))
    }

    fn frozen_of(&self, key: &PublicKey) -> usize {
        self.chain
            .offline
            .frozen
            .values()
            .filter(|owner| *owner == key)
            .count()
    }
}

/// Chain where `user` has 1000, three miners mined a block each and published the CVR
fn network_with_car(user: &Wallet) -> Network {
    let miners: Vec<PublicKey> =
        (0..3).map(|_| Wallet::new().0.to_public_key()).collect();
    let chain = Chain::with_difficulty(
        vec![TransactionOutput::new(1000, user)],
        TEST_DIFFICULTY,
    );
    let mut network = Network {
        chain,
        miners: miners.clone(),
        shares: Vec::new(),
    };
    network.mine_empty(3);

    let mut participants = miners.clone();
    participants.sort();
    let threshold = car_threshold(participants.len());
    network.shares = run_dkg_with(&participants, threshold, 0);
    let record = NetworkKeyRecord {
        epoch: 0,
        verifying_key: verifying_key_bytes(&network.shares[0].2),
        participants,
        threshold,
    };
    network.mine(
        &[],
        OfflineBlockData {
            network_keys: vec![record],
            ..Default::default()
        },
    );
    network
}

/// `user` deposits `amount` to `wallet`, the network authorizes it and the wallet imports it
fn deposit(
    network: &mut Network,
    user: &(Wallet, WalletPK),
    wallet: &mut OfflineWallet,
    amount: u64,
) -> Transaction {
    let coins = network.chain.utxos_owned_by(&user.0.to_public_key());
    let deposit = wallet.deposit_transaction(&user.1, &coins, amount).unwrap();
    network.mine(std::slice::from_ref(&deposit), OfflineBlockData::default());

    // Not before B confirmations
    let authorization = network.authorize(&deposit);
    let mut early = Block::candidate(&network.chain, &[], &network.miners[0]);
    early.set_offline_data(OfflineBlockData {
        authorizations: vec![authorization.clone()],
        ..Default::default()
    });
    assert!(network
        .chain
        .validate_block(&early.mine_block(TEST_DIFFICULTY))
        .is_err());

    network.mine_empty(DEPOSIT_CONFIRMATIONS);
    network.mine(
        &[],
        OfflineBlockData {
            authorizations: vec![authorization.clone()],
            ..Default::default()
        },
    );

    wallet.trust_network_keys(network.chain.offline.network_keys.clone());
    let on_chain =
        network.chain.offline.authorizations[&deposit.txid()].clone();
    wallet.import_deposit(deposit.clone(), on_chain).unwrap();
    deposit
}

#[test]
fn deposit_freezes_coins_and_needs_network_authorization() {
    let user = Wallet::new();
    let mut network = network_with_car(&user.0);
    let mut alice = OfflineWallet::new();

    let deposit = deposit(&mut network, &user, &mut alice, 600);
    assert_eq!(alice.balance(), 600);
    // The change went back to the user, the deposit is frozen
    assert_eq!(network.balance(&user.0.to_public_key()), 400);
    assert_eq!(network.frozen_of(&alice.ovk()), 1);

    // The frozen coin can't be spent online, even signed by its owner
    let frozen = deposit.deposited_utxo().unwrap();
    let spend = alice.withdraw(user.0.to_public_key());
    assert!(spend.is_err(), "nothing was released yet");
    let mut online = Transaction::new(
        cleyto_coin::chain::utxo::TransactionInput::from_utxos(&[frozen]),
        vec![TransactionOutput::new(600, &user.0)],
    )
    .unwrap();
    online.inputs[0].signature = Some(vec![0; 256]);
    assert!(matches!(
        network.chain.validate_transaction(&online),
        Err(CleytonError::TransactionError(TransactionError::FrozenUtxo))
    ));

    // A forged authorization (not signed by the CAR) is refused by the TEE
    let mut bob = OfflineWallet::new();
    bob.trust_network_keys(network.chain.offline.network_keys.clone());
    let fake = DepositAuthorization::unsigned(
        deposit.txid(),
        bob.ovk(),
        deposit.deposited_utxo().unwrap(),
        0,
    );
    assert!(bob.import_deposit(deposit, fake).is_err());
    assert_eq!(bob.balance(), 0);
}

#[test]
fn offline_payment_and_resynchronization() {
    let user = Wallet::new();
    let mut network = network_with_car(&user.0);
    let mut alice = OfflineWallet::new();
    let mut bob = OfflineWallet::new();
    bob.trust_network_keys(network.chain.offline.network_keys.clone());
    deposit(&mut network, &user, &mut alice, 600);

    // --- Offline: Alice pays Bob 250 ---
    let request = bob.request_payment(250);
    let offer = alice.pay(&request).unwrap();
    // The inputs are frozen in Alice's TEE until Bob answers
    assert_eq!(alice.balance(), 0);
    let response = bob.receive(offer.clone()).unwrap();
    assert_eq!(response.result, PaymentResult::Success);
    alice.finish_payment(response).unwrap();
    assert_eq!(alice.balance(), 350);
    assert_eq!(bob.balance(), 250);
    assert_eq!(alice.tee().theta(), 3);
    assert_eq!(bob.tee().theta(), 1);

    // Replay of the same offer: the nonce was already used
    let replayed = bob.receive(offer).unwrap();
    assert!(matches!(replayed.result, PaymentResult::Error(_)));
    assert_eq!(bob.balance(), 250);

    // --- Bob resynchronizes first: Alice's payment is settled now ---
    let bob_record = bob.resync_record().unwrap();
    network.mine(
        &[],
        OfflineBlockData {
            resyncs: vec![bob_record.clone()],
            ..Default::default()
        },
    );
    assert_eq!(network.balance(&bob.ovk()), 250);
    // Bob's coins were released, Alice's change is still frozen (she didn't resync)
    assert_eq!(network.frozen_of(&bob.ovk()), 0);
    assert_eq!(network.frozen_of(&alice.ovk()), 1);
    assert!(network.chain.offline.disputed.is_empty());

    // The same resynchronization can't be replayed
    let mut replay = Block::candidate(&network.chain, &[], &network.miners[0]);
    replay.set_offline_data(OfflineBlockData {
        resyncs: vec![bob_record],
        ..Default::default()
    });
    assert!(network
        .chain
        .validate_block(&replay.mine_block(TEST_DIFFICULTY))
        .is_err());

    // Bob moves his coins to an online wallet
    let (bob_online, _) = Wallet::new();
    let withdrawal = bob.withdraw(bob_online.to_public_key()).unwrap();
    network.mine(&[withdrawal], OfflineBlockData::default());
    assert_eq!(network.balance(&bob_online.to_public_key()), 250);

    // --- Alice resynchronizes: her payment is already settled, the change is released ---
    let alice_record = alice.resync_record().unwrap();
    network.mine(
        &[],
        OfflineBlockData {
            resyncs: vec![alice_record],
            ..Default::default()
        },
    );
    assert_eq!(network.frozen_of(&alice.ovk()), 0);
    assert_eq!(network.balance(&alice.ovk()), 350);
    let (alice_online, _) = Wallet::new();
    network.mine(
        &[alice.withdraw(alice_online.to_public_key()).unwrap()],
        OfflineBlockData::default(),
    );
    assert_eq!(network.balance(&alice_online.to_public_key()), 350);

    // Everything the user deposited is accounted for
    assert_eq!(network.balance(&user.0.to_public_key()) + 250 + 350, 1000);
}

#[test]
fn coins_received_offline_can_be_spent_offline_again() {
    let user = Wallet::new();
    let mut network = network_with_car(&user.0);
    let (mut alice, mut bob, mut carol) = (
        OfflineWallet::new(),
        OfflineWallet::new(),
        OfflineWallet::new(),
    );
    let keys = network.chain.offline.network_keys.clone();
    bob.trust_network_keys(keys.clone());
    carol.trust_network_keys(keys);
    deposit(&mut network, &user, &mut alice, 500);

    // Alice -> Bob 500, Bob -> Carol 200, all offline
    let request = bob.request_payment(500);
    let response = bob.receive(alice.pay(&request).unwrap()).unwrap();
    alice.finish_payment(response).unwrap();
    let request = carol.request_payment(200);
    let response = carol.receive(bob.pay(&request).unwrap()).unwrap();
    assert!(response.is_success());
    bob.finish_payment(response).unwrap();
    assert_eq!(
        (alice.balance(), bob.balance(), carol.balance()),
        (0, 300, 200)
    );

    // Carol resynchronizes before anyone else: both payments are settled
    let record = carol.resync_record().unwrap();
    network.mine(
        &[],
        OfflineBlockData {
            resyncs: vec![record],
            ..Default::default()
        },
    );
    assert_eq!(network.balance(&carol.ovk()), 200);
    assert_eq!(network.balance(&bob.ovk()), 300);
    assert_eq!(network.frozen_of(&carol.ovk()), 0);
    // Bob's change is frozen until he resynchronizes
    assert_eq!(network.frozen_of(&bob.ovk()), 1);
}

#[test]
fn tampered_local_chain_is_detected() {
    let user = Wallet::new();
    let mut network = network_with_car(&user.0);
    let mut alice = OfflineWallet::new();
    let mut bob = OfflineWallet::new();
    bob.trust_network_keys(network.chain.offline.network_keys.clone());
    deposit(&mut network, &user, &mut alice, 600);

    // The ANC is outside the TEE: inflating the deposit in it is caught by the TEE itself...
    let honest = alice.anc.clone();
    if let LocalEntry::Deposit { authorization, .. } =
        &mut alice.anc.blocks[0].entry
    {
        authorization.coin.output.value = 6000;
    }
    assert!(alice.pay(&bob.request_payment(100)).is_err());

    // ...and by anyone checking the TEE's signatures
    assert!(alice.anc.verify(&alice.ovk()).is_err());
    alice.anc = honest;

    // A payment altered after the TEE signed it is refused by the receiver
    let mut offer = alice.pay(&bob.request_payment(100)).unwrap();
    offer.transaction.outputs[0].value = 600;
    let response = bob.receive(offer).unwrap();
    assert!(matches!(response.result, PaymentResult::Error(_)));
    assert_eq!(bob.balance(), 0);

    // Alice gets M_erro: her coins are released in the TEE
    alice.finish_payment(response).unwrap();
    assert_eq!(alice.balance(), 600);
}

#[test]
fn payment_without_answer_keeps_inputs_frozen_after_resync() {
    let user = Wallet::new();
    let mut network = network_with_car(&user.0);
    let mut alice = OfflineWallet::new();
    let mut bob = OfflineWallet::new();
    bob.trust_network_keys(network.chain.offline.network_keys.clone());
    deposit(&mut network, &user, &mut alice, 600);

    // Alice sends, Bob never answers (error case 3 of the proposal)
    let _ = alice.pay(&bob.request_payment(100)).unwrap();
    let record = alice.resync_record().unwrap();
    network.mine(
        &[],
        OfflineBlockData {
            resyncs: vec![record],
            ..Default::default()
        },
    );

    // The input stays frozen, nothing was released
    assert_eq!(network.frozen_of(&alice.ovk()), 1);
    assert!(alice.withdraw(user.0.to_public_key()).is_err());
}

/// If a TEE is broken (assumption 2 of the proposal violated), its state can be cloned and the
/// same coins paid to two receivers. The receivers can't notice offline, but the network does
/// when they resynchronize: the first payment is settled, the second can't be, and the wallet
/// that received it keeps its coins frozen (disputed) until the case is cleared.
#[test]
fn cloned_tee_double_spend_is_caught_on_resync() {
    let user = Wallet::new();
    let mut network = network_with_car(&user.0);
    let mut alice = OfflineWallet::new();
    let (mut bob, mut carol) = (OfflineWallet::new(), OfflineWallet::new());
    let keys = network.chain.offline.network_keys.clone();
    bob.trust_network_keys(keys.clone());
    carol.trust_network_keys(keys);
    deposit(&mut network, &user, &mut alice, 600);

    let dir = std::env::temp_dir()
        .join(format!("cleyto_clone_{}", rand::random::<u64>()));
    alice.save(&dir).unwrap();
    let mut alice_clone = OfflineWallet::load(&dir).unwrap();
    let _ = std::fs::remove_dir_all(&dir);

    let request = bob.request_payment(600);
    let response = bob.receive(alice.pay(&request).unwrap()).unwrap();
    assert!(response.is_success());
    let request = carol.request_payment(600);
    let response = carol.receive(alice_clone.pay(&request).unwrap()).unwrap();
    assert!(
        response.is_success(),
        "offline, the double spend can't be seen"
    );

    for wallet in [&mut bob, &mut carol] {
        let record = wallet.resync_record().unwrap();
        network.mine(
            &[],
            OfflineBlockData {
                resyncs: vec![record],
                ..Default::default()
            },
        );
    }

    assert_eq!(network.balance(&bob.ovk()), 600);
    assert_eq!(network.balance(&carol.ovk()), 0);
    assert!(network.chain.offline.disputed.contains(&carol.ovk()));
    assert_eq!(network.frozen_of(&bob.ovk()), 0);
}
