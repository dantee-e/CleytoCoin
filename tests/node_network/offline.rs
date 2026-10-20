//! The offline payment system over a real network: three mining nodes run the DKG of the CAR,
//! authorize a deposit with a threshold signature, and process a resynchronization.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use cleyto_coin::chain::testing::TEST_DIFFICULTY;
use cleyto_coin::chain::utxo::{PublicKey, TransactionOutput, UTXO};
use cleyto_coin::chain::wallet::Wallet;
use cleyto_coin::chain::Chain;
use cleyto_coin::node::NodeState;
use cleyto_coin::offline::wallet::OfflineWallet;
use cleyto_coin::{
    fetch_deposit_authorization, fetch_network_keys, fetch_utxos,
    send_transaction_to, submit_resync,
};
use serial_test::serial;

use super::{wait_for, Network};

const DISCOVERY_PORT: u16 = 9610;
const NODE_URL: &str = "http://127.0.0.1:9611";

fn frozen_of(state: &Arc<Mutex<NodeState>>, key: &PublicKey) -> usize {
    state
        .lock()
        .unwrap()
        .chain()
        .offline
        .frozen
        .values()
        .filter(|owner| *owner == key)
        .count()
}

fn balance(state: &Arc<Mutex<NodeState>>, key: &PublicKey) -> u64 {
    UTXO::sum(&state.lock().unwrap().chain().utxos_owned_by(key))
}

#[test]
#[serial(node_port)]
fn deposit_authorized_by_the_network_and_resynchronized() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let user = Wallet::new();
    let genesis = Chain::with_difficulty(
        vec![TransactionOutput::new(1000, &user.0)],
        TEST_DIFFICULTY,
    );

    let mut network = Network::start(DISCOVERY_PORT);
    let nodes: Vec<Arc<Mutex<NodeState>>> = (0..3)
        .map(|i| {
            network.add_node(
                &format!("offline_net_{i}"),
                9611 + i as u16,
                genesis.clone(),
                true,
                DISCOVERY_PORT,
            )
        })
        .collect();

    // The three nodes mine, become eligible and run the DKG of the CAR
    wait_for("the CVR to be published", Duration::from_secs(90), || {
        nodes.iter().all(|node| {
            let node = node.lock().unwrap();
            !node.chain().offline.network_keys.is_empty()
                && node.holds_car_share()
        })
    });
    let keys = runtime.block_on(fetch_network_keys(NODE_URL)).unwrap();
    assert_eq!(keys.last().unwrap().participants.len(), 3);

    // The user deposits 600 to Alice's offline wallet
    let mut alice = OfflineWallet::new();
    let mut bob = OfflineWallet::new();
    alice.trust_network_keys(keys.clone());
    bob.trust_network_keys(keys);

    let coins = runtime
        .block_on(fetch_utxos(NODE_URL, &user.0.to_public_key()))
        .unwrap();
    let deposit = alice.deposit_transaction(&user.1, &coins, 600).unwrap();
    runtime
        .block_on(send_transaction_to(NODE_URL, deposit.clone()))
        .unwrap();

    // After B confirmations, the coordinator gathers t signature shares
    wait_for(
        "the deposit to be authorized",
        Duration::from_secs(90),
        || {
            runtime
                .block_on(fetch_deposit_authorization(NODE_URL, deposit.txid()))
                .unwrap()
                .is_some()
        },
    );
    let authorization = runtime
        .block_on(fetch_deposit_authorization(NODE_URL, deposit.txid()))
        .unwrap()
        .unwrap();
    alice.import_deposit(deposit, authorization).unwrap();
    assert_eq!(alice.balance(), 600);
    assert_eq!(frozen_of(&nodes[2], &alice.ovk()), 1);

    // Offline: Alice pays Bob 250
    let request = bob.request_payment(250);
    let offer = alice.pay(&request).unwrap();
    let response = bob.receive(offer).unwrap();
    assert!(response.is_success());
    alice.finish_payment(response).unwrap();

    // Bob resynchronizes through another node
    let record = bob.resync_record().unwrap();
    runtime
        .block_on(submit_resync("http://127.0.0.1:9612", record))
        .unwrap();
    wait_for(
        "the resynchronization to be mined",
        Duration::from_secs(60),
        || {
            nodes.iter().all(|node| {
                balance(node, &bob.ovk()) == 250
                    && frozen_of(node, &bob.ovk()) == 0
            })
        },
    );
    // Alice's change waits for her own resynchronization
    assert_eq!(frozen_of(&nodes[0], &alice.ovk()), 1);

    // Bob moves the coins online
    let (bob_online, _) = Wallet::new();
    let withdrawal = bob.withdraw(bob_online.to_public_key()).unwrap();
    runtime
        .block_on(send_transaction_to(NODE_URL, withdrawal))
        .unwrap();
    wait_for(
        "the withdrawal to be mined",
        Duration::from_secs(60),
        || balance(&nodes[1], &bob_online.to_public_key()) == 250,
    );
}
