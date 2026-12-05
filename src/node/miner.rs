use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use crate::chain::block::Block;
use crate::node::logger::Logger;
use crate::node::resolve_requests::messages::send::notify_new_block;
use crate::node::{sync, NodeState};

/// Mines blocks until `stop` is set. Each round takes a snapshot of the chain and the pool,
/// builds a candidate block with the pool's valid transactions and mines it without holding
/// the lock. If the chain changes in the meantime (another node's block arrived) the candidate
/// is outdated, so it is dropped and a new round starts.
pub fn mining_loop(
    state: Arc<Mutex<NodeState>>,
    stop: Arc<AtomicBool>,
    min_block_interval: Duration,
    logger: Arc<Logger>,
) {
    let mut last_block = Instant::now() - min_block_interval;
    // Random extra wait, so that nodes mining at the same rate don't keep finding blocks at
    // the same time (forks)
    let mut jitter = Duration::ZERO;

    // WHat does this mean?
    while !stop.load(Ordering::Relaxed) {
        let since_last = last_block.elapsed();
        let wait = min_block_interval + jitter;
        if since_last < wait {
            thread::sleep((wait - since_last).min(Duration::from_millis(50)));
            continue;
        }

        let (candidate, difficulty, tip) = {
            let state = state.lock().unwrap();
            let chain = state.chain();
            let mut candidate = Block::candidate(
                chain,
                state.transactions_pool(),
                &state.identity().public_key(),
            );
            sync::fill_candidate_extras(&state, &mut candidate);
            (candidate, chain.difficulty, chain.get_last_hash())
        };

        let should_stop = || {
            // What does this mean? (stop.load(ordering::relaxed), the rest I can understand)
            stop.load(Ordering::Relaxed)
                || state.lock().unwrap().chain().get_last_hash() != tip
        };
        let Some(block) = candidate.mine_block_until(difficulty, should_stop)
        else {
            continue;
        };

        let added = {
            let mut state = state.lock().unwrap();
            match state.try_push_to_chain(block.clone()) {
                Ok(()) => Some(state.connected_nodes().clone()),
                Err(e) => {
                    // The chain changed between the last check and the lock
                    logger.log_error(format!("Mined block was rejected: {e}"));
                    None
                }
            }
        };

        if let Some(connected_nodes) = added {
            last_block = Instant::now();
            jitter = min_block_interval.mul_f64(rand::random::<f64>());
            logger.log(format!(
                "Mined block {} at height {}",
                block.hash(),
                block.height()
            ));
            notify_new_block(&block, &connected_nodes, None);
            sync::after_chain_update(&state);
        }
    }
}
