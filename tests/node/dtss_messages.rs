//! Characterization tests of the DTSS message plane (`src/node/dtss.rs`).
//!
//! These tests pin down how the nodes exchange DTSS messages *today*, before
//! `src/node/dtss.rs` is rewritten for readability: the DKG of the CAR between
//! eligible nodes, the replay of the messages of an unfinished DKG, the
//! authorization of a deposit by a threshold signature, and the cases the
//! nodes refuse. They are the safety net of the rewrite (AI_REWRITE_INSTRUCTIONS.md
//! §3.2): they must keep passing, with the same assertions, while the file is
//! restructured.
//!
//! The nodes run as real servers on loopback ports, so every DTSS message flows
//! through the same HTTP message plane the production network uses. The test
//! drives the chain — it mines every block itself, with the difficulty of
//! `TEST_DIFFICULTY` — and watches the states of the nodes.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use cleyto_coin::chain::block::Block;
use cleyto_coin::chain::testing::{mine_next, TEST_DIFFICULTY};
use cleyto_coin::chain::utils::car_threshold;
use cleyto_coin::chain::utxo::{PublicKey, TransactionOutput};
use cleyto_coin::chain::wallet::{Wallet, WalletPK};
use cleyto_coin::chain::Chain;
use cleyto_coin::node::{Message, NodeState, RunOptions};
use cleyto_coin::offline::authorization::NetworkKeyRecord;
use cleyto_coin::offline::resync::OfflineBlockData;
use cleyto_coin::{kill_node, run_server_thread_with_options};
use serial_test::serial;

/// Polls `condition` until it is true, panicking with `what` after `timeout`
fn wait_for(what: &str, timeout: Duration, condition: impl Fn() -> bool) {
    let deadline = Instant::now() + timeout;
    while !condition() {
        if Instant::now() > deadline {
            panic!("Timed out waiting for: {what}");
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// A node of the test: a real server on a loopback port, killed when dropped,
/// so a failing assertion doesn't leave it holding the port
struct TestNode {
    name: String,
    port: u16,
    state: Arc<Mutex<NodeState>>,
    key_file: PathBuf,
}

impl Drop for TestNode {
    fn drop(&mut self) {
        let _ = kill_node(self.name.clone());
        let _ = std::fs::remove_file(&self.key_file);
    }
}

/// Starts a node identified by `key`, running with `chain` and not mining
fn start_node(name: &str, port: u16, chain: Chain, key: &WalletPK) -> TestNode {
    let key_file =
        std::env::temp_dir().join(format!("cleyto_dtss_test_{name}.pem"));
    std::fs::write(&key_file, key.to_pem()).unwrap();

    let options = RunOptions {
        port,
        mine: false,
        discovery: None,
        key_file: Some(key_file.clone()),
        ..RunOptions::default()
    };
    let (_, state) =
        run_server_thread_with_options(name.to_string(), chain, options);
    TestNode {
        name: name.to_string(),
        port,
        state,
        key_file,
    }
}

/// POSTs `message` to the node's `/messages` endpoint, returning the status
fn post_message(node: &TestNode, message: &Message) -> reqwest::StatusCode {
    reqwest::blocking::Client::new()
        .post(format!("http://127.0.0.1:{}/messages", node.port))
        .body(serde_json::to_string(message).unwrap())
        .send()
        .unwrap()
        .status()
}

/// Like `post_message`, but the message must be accepted
fn deliver(node: &TestNode, message: &Message) {
    let status = post_message(node, message);
    assert_eq!(status, 200, "the node refused the message");
}

/// Tells every node about every other node, so they all compute the same
/// eligible set (learning a node doesn't sync the chain, which these tests
/// control block by block)
fn connect_all(nodes: &[TestNode]) {
    let infos: Vec<_> = nodes
        .iter()
        .map(|node| {
            node.state
                .lock()
                .unwrap()
                .self_info()
                .expect("the node is running, so it knows its own address")
        })
        .collect();
    for node in nodes {
        for info in &infos {
            deliver(node, &Message::NewNode(info.clone()));
        }
    }
}

/// Mines the next block of `chain` with the reward for `miner`, adds it to
/// `chain` and hands it to `node`, which relays it to the others
fn mine_and_post(
    chain: &mut Chain,
    node: &TestNode,
    miner: &PublicKey,
) -> Block {
    let block = mine_next(chain, &[], miner);
    chain.try_add_block(block.clone()).unwrap();
    deliver(node, &Message::Block(block.clone()));
    block
}

/// Mines the next block of `chain` with `offline` data in it, adds it to
/// `chain` and hands it to `node`, which relays it to the others
fn mine_offline_and_post(
    chain: &mut Chain,
    node: &TestNode,
    miner: &PublicKey,
    offline: OfflineBlockData,
) -> Block {
    let mut candidate = Block::candidate(chain, &[], miner);
    candidate.set_offline_data(offline);
    let block = candidate.mine_block(chain.difficulty);
    chain.try_add_block(block.clone()).unwrap();
    deliver(node, &Message::Block(block.clone()));
    block
}

/// The CVRs the node is waiting to mine
fn pending_network_keys(node: &TestNode) -> Vec<NetworkKeyRecord> {
    node.state
        .lock()
        .unwrap()
        .pending_offline()
        .network_keys
        .clone()
}

/// A chain that gives 1000 to `user`, where every key of `miners` mined one
/// block (the minimum to be eligible for the CAR)
fn chain_where_everyone_mined(miners: &[PublicKey], user: &Wallet) -> Chain {
    let mut chain = Chain::with_difficulty(
        vec![TransactionOutput::new(1000, user)],
        TEST_DIFFICULTY,
    );
    for miner in miners {
        let block = mine_next(&chain, &[], miner);
        chain.try_add_block(block).unwrap();
    }
    chain
}

#[test]
#[serial(node_port)]
fn three_eligible_nodes_run_the_dkg_and_hold_the_same_cvr() {
    let keys: Vec<(Wallet, WalletPK)> = (0..3).map(|_| Wallet::new()).collect();
    let node_keys: Vec<PublicKey> = keys
        .iter()
        .map(|(wallet, _)| wallet.to_public_key())
        .collect();
    let user = Wallet::new();
    let mut chain = chain_where_everyone_mined(&node_keys, &user.0);

    let nodes = vec![
        start_node("dtss_happy_a", 9710, chain.clone(), &keys[0].1),
        start_node("dtss_happy_b", 9711, chain.clone(), &keys[1].1),
        start_node("dtss_happy_c", 9712, chain.clone(), &keys[2].1),
    ];
    connect_all(&nodes);

    // A new block makes every eligible node start its part of the DKG
    mine_and_post(&mut chain, &nodes[0], &node_keys[0]);

    wait_for(
        "the DKG to finish on every node",
        Duration::from_secs(60),
        || {
            nodes
                .iter()
                .all(|node| pending_network_keys(node).len() == 1)
        },
    );

    // All three ended up with the same CVR: epoch 0, every participant, the
    // threshold of the proposal
    let records: Vec<NetworkKeyRecord> = nodes
        .iter()
        .map(|node| {
            let mut records = pending_network_keys(node);
            assert_eq!(records.len(), 1);
            records.pop().unwrap()
        })
        .collect();
    let record = &records[0];
    let mut participants = node_keys.clone();
    participants.sort();
    assert_eq!(record.epoch, 0);
    assert_eq!(record.participants, participants);
    assert_eq!(record.threshold, car_threshold(participants.len()));
    assert!(
        records.iter().all(|other| other == record),
        "the nodes hold different CVRs"
    );

    // Once the CVR is mined, every node holds a share of the CAR
    mine_offline_and_post(
        &mut chain,
        &nodes[0],
        &node_keys[1],
        OfflineBlockData {
            network_keys: vec![record.clone()],
            ..OfflineBlockData::default()
        },
    );
    wait_for(
        "the CVR to be on every chain",
        Duration::from_secs(60),
        || {
            nodes
                .iter()
                .all(|node| node.state.lock().unwrap().holds_car_share())
        },
    );
}
