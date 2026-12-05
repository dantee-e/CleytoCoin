use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use cleyto_coin::{
    chain::{
        testing::{spend_all, TEST_DIFFICULTY},
        utxo::{TransactionOutput, UTXO},
        wallet::Wallet,
        Chain,
    },
    discovery::run_discovery_server_thread,
    kill_node,
    node::{Message, NodeState, RunOptions},
    run_server_thread_with_options,
};
use serial_test::serial;

pub mod offline;

pub const DISCOVERY_PORT: u16 = 9600;

/// Kills the nodes and the discovery server when dropped, so a failing assert doesn't leave
/// them holding the ports for the next test
pub struct Network {
    pub nodes: Vec<(String, Arc<Mutex<NodeState>>)>,
    pub discovery_stop: Arc<std::sync::atomic::AtomicBool>,
}
impl Drop for Network {
    fn drop(&mut self) {
        for (name, _) in &self.nodes {
            let _ = kill_node(name.clone());
        }
        self.discovery_stop.store(true, Ordering::Relaxed);
        // Lets the threads release the ports
        std::thread::sleep(Duration::from_millis(300));
    }
}

impl Network {
    pub fn start(discovery_port: u16) -> Self {
        Self {
            nodes: Vec::new(),
            discovery_stop: run_discovery_server_thread(discovery_port),
        }
    }

    pub fn add_node(
        &mut self,
        name: &str,
        port: u16,
        chain: Chain,
        mine: bool,
        discovery_port: u16,
    ) -> Arc<Mutex<NodeState>> {
        let options = RunOptions {
            port,
            mine,
            min_block_interval: Duration::from_millis(200),
            discovery: Some(
                format!("127.0.0.1:{discovery_port}").parse().unwrap(),
            ),
            ..RunOptions::default()
        };
        let (name, state) =
            run_server_thread_with_options(name.to_string(), chain, options);
        self.nodes.push((name, Arc::clone(&state)));
        state
    }
}

/// Polls `condition` until it is true, panicking with `what` after `timeout`
pub fn wait_for(what: &str, timeout: Duration, condition: impl Fn() -> bool) {
    let deadline = Instant::now() + timeout;
    while !condition() {
        if Instant::now() > deadline {
            panic!("Timed out waiting for: {what}");
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

pub fn height(state: &Arc<Mutex<NodeState>>) -> u64 {
    state.lock().unwrap().chain().get_last_index()
}

#[test]
#[serial(node_port)]
fn nodes_find_each_other_and_share_blocks_and_transactions() {
    let sender = Wallet::new();
    let (receiver, _) = Wallet::new();
    let genesis = Chain::with_difficulty(
        vec![TransactionOutput::new(1000, &sender.0)],
        TEST_DIFFICULTY,
    );

    let mut network = Network::start(DISCOVERY_PORT);
    let miner = network.add_node(
        "net_miner",
        9601,
        genesis.clone(),
        true,
        DISCOVERY_PORT,
    );
    let follower = network.add_node(
        "net_follower",
        9602,
        genesis.clone(),
        false,
        DISCOVERY_PORT,
    );

    // They find each other through the discovery server
    wait_for("nodes to connect", Duration::from_secs(10), || {
        follower.lock().unwrap().connected_nodes().len() == 1
            && miner.lock().unwrap().connected_nodes().len() == 1
    });

    // Blocks mined by one reach the other
    wait_for(
        "follower to get mined blocks",
        Duration::from_secs(20),
        || height(&follower) >= 3,
    );

    // A transaction sent to the follower reaches the miner and gets mined
    let transaction = spend_all(
        follower.lock().unwrap().chain(),
        &sender,
        vec![TransactionOutput::new(1000, &receiver)],
    );
    let body =
        serde_json::to_string(&Message::Transaction(transaction)).unwrap();
    let status = reqwest::blocking::Client::new()
        .post("http://127.0.0.1:9602/messages")
        .body(body)
        .send()
        .unwrap()
        .status();
    assert_eq!(status, 200);

    wait_for("transaction to be mined", Duration::from_secs(20), || {
        UTXO::sum(
            &follower
                .lock()
                .unwrap()
                .chain()
                .utxos_owned_by(&receiver.to_public_key()),
        ) == 1000
    });

    // Only the miner mined blocks, so it is the only eligible node for the CAR
    let eligible = follower.lock().unwrap().eligible_nodes();
    assert_eq!(eligible.len(), 1);
    assert_eq!(
        eligible[0].der_key().unwrap(),
        miner.lock().unwrap().identity().public_key()
    );

    // A node joining later adopts the longest chain
    let late =
        network.add_node("net_late", 9603, genesis, false, DISCOVERY_PORT);
    wait_for("late node to sync", Duration::from_secs(15), || {
        height(&late) >= height(&follower) - 1 && height(&late) > 3
    });
    let (late_chain, follower_chain) = (
        late.lock().unwrap().chain().blocks.len(),
        follower.lock().unwrap().chain().blocks.len(),
    );
    assert!(late_chain + 2 >= follower_chain);
}
