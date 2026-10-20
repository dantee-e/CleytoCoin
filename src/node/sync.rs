//! Keeping the node in sync with the network: finding the other nodes through the discovery
//! server, resolving chain conflicts and the work done after every change to the chain.

use std::collections::HashSet;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use crate::chain::block::Block;
use crate::chain::Chain;
use crate::discovery;
use crate::node::logger::Logger;
use crate::node::resolve_requests::messages::send::send_message;
use crate::node::{dtss, ConnectedNodeInfo, Message, NodeState};

/// Time between two registrations on the discovery server
pub const HEARTBEAT_INTERVAL: Duration = Duration::from_secs(2);

/// Asks every connected node for its chain and adopts the longest valid one, if it is longer
/// than ours and starts from the same genesis. This is the longest chain rule: all blocks have
/// the same difficulty, so the longest chain is the one with the most work. Returns whether the
/// chain was replaced.
pub fn sync_chain(state: &Arc<Mutex<NodeState>>) -> bool {
    let (connected_nodes, genesis, difficulty) = {
        let state = state.lock().unwrap();
        (
            state.connected_nodes().clone(),
            state.chain().genesis().to_header(),
            state.chain().difficulty,
        )
    };

    let best = send_message(&Message::GetChain, &connected_nodes, None)
        .into_iter()
        .filter_map(|(_, answer)| {
            let blocks: Vec<Block> =
                serde_json::from_str(&answer.ok()?).ok()?;
            // Never trust what a node sends back: the whole chain is validated
            let chain = Chain::from_blocks(blocks, difficulty).ok()?;
            (chain.genesis().to_header() == genesis).then_some(chain)
        })
        .max_by_key(|chain| chain.blocks.len());

    let Some(best) = best else {
        return false;
    };

    let replaced = {
        let mut state = state.lock().unwrap();
        // Checked again, the chain may have grown while we were asking
        if best.blocks.len() > state.chain().blocks.len() {
            state.replace_chain(best);
            true
        } else {
            false
        }
    };
    if replaced {
        after_chain_update(state);
    }
    replaced
}

/// Registers the node on the discovery server every `HEARTBEAT_INTERVAL`, until `stop` is set.
/// The nodes it didn't know are added to the connected nodes and told about this one, and the
/// ones the server dropped (offline) are removed, so the connected nodes are the active nodes
/// of the network. Whenever new nodes are found, the chain is synced with them.
pub fn discovery_loop(
    state: Arc<Mutex<NodeState>>,
    discovery: SocketAddr,
    stop: Arc<AtomicBool>,
    logger: Arc<Logger>,
) {
    while !stop.load(Ordering::Relaxed) {
        let me = state.lock().unwrap().self_info();
        if let Some(me) = me {
            match discovery::register(discovery, &me) {
                Ok(alive) => {
                    let alive: HashSet<ConnectedNodeInfo> = alive
                        .into_iter()
                        .filter(|node| node.address != me.address)
                        .collect();
                    let new_nodes: HashSet<ConnectedNodeInfo> = {
                        let mut state = state.lock().unwrap();
                        let new = alive
                            .difference(state.connected_nodes())
                            .cloned()
                            .collect();
                        state.connected_nodes = alive;
                        new
                    };

                    if !new_nodes.is_empty() {
                        send_message(&Message::NewNode(me), &new_nodes, None);
                        sync_chain(&state);
                    }
                }
                Err(e) => logger.log_error(format!(
                    "Could not register on the discovery server: {e}"
                )),
            }
        }

        // Sleeps in small steps so that stopping the node is fast
        let mut slept = Duration::ZERO;
        while slept < HEARTBEAT_INTERVAL && !stop.load(Ordering::Relaxed) {
            thread::sleep(Duration::from_millis(50));
            slept += Duration::from_millis(50);
        }
    }
}

/// Work done after the chain changes (block mined, received, or chain replaced): the DTSS
/// (a new DKG if the eligible nodes changed, authorizing deposits with enough confirmations)
pub fn after_chain_update(state: &Arc<Mutex<NodeState>>) {
    let (outgoing, to_coordinate) = state.lock().unwrap().dtss_after_update();
    dtss::deliver(outgoing);
    for txid in to_coordinate {
        let state = Arc::clone(state);
        thread::spawn(move || dtss::coordinate_authorization(&state, txid));
    }
}

/// Adds to a block being mined the data that isn't transactions
pub fn fill_candidate_extras(state: &NodeState, block: &mut Block) {
    dtss::fill_offline_data(state, block);
}
