use crate::{
    chain::{block::Block, transaction::Transaction, utxo::OutPoint},
    error_handling::{CleytonError, TransactionError},
    node::{
        resolve_requests::{
            errors::HTTPResponseError,
            helpers::HTTPResult,
            messages::send::{notify_new_block, notify_new_transaction},
            methods::{Content, HTTPResponse},
        },
        sync, NodeState,
    },
};
use serde_json::json;
use std::{
    collections::HashSet,
    sync::{Arc, Mutex},
    thread,
};

/// What receiving a block did to the node
enum NewBlockOutcome {
    /// Already had it, or it is on a fork not longer than the current chain
    Ignored,
    /// It extended the chain
    Added,
    /// It is on a longer chain than ours, which we don't have the blocks of
    Behind,
}

/// A block on top of the chain is validated and added, and relayed to the other nodes. A block
/// of a longer chain we don't know (a chain conflict, or this node fell behind) makes the node
/// ask its peers for their chains and adopt the longest valid one (see `sync::sync_chain`).
/// Blocks of forks not longer than the current chain are ignored: the first chain seen wins
/// until a longer one shows up.
pub fn process_new_block(
    block: Block,
    source: Option<&[u8]>,
    state: Arc<Mutex<NodeState>>,
) -> HTTPResult {
    let outcome = {
        let mut state = state.lock().unwrap();
        let chain = state.chain();

        // Checked against the chain in memory: blocks received from other nodes are not
        // written to disk
        if chain.contains_block(&block.hash()) {
            NewBlockOutcome::Ignored
        } else if block.previous_hash() == chain.get_last_hash() {
            state
                .try_push_to_chain(block.clone())
                .map_err(validation_error_to_http)?;
            NewBlockOutcome::Added
        } else if block.height() > chain.get_last_index() {
            NewBlockOutcome::Behind
        } else {
            NewBlockOutcome::Ignored
        }
    };

    match outcome {
        NewBlockOutcome::Ignored => {}
        NewBlockOutcome::Added => {
            // Relayed in the background, so that the sender doesn't wait for the whole network
            let source = source.map(|s| s.to_vec());
            thread::spawn(move || {
                let connected_nodes =
                    state.lock().unwrap().connected_nodes().clone();
                notify_new_block(&block, &connected_nodes, source.as_deref());
                sync::after_chain_update(&state);
            });
        }
        NewBlockOutcome::Behind => {
            thread::spawn(move || {
                sync::sync_chain(&state);
            });
        }
    }

    Ok(HTTPResponse::OK(None))
}

pub(crate) fn validation_error_to_http(
    error: CleytonError,
) -> HTTPResponseError {
    match error {
        CleytonError::TransactionError(e) => match e {
            TransactionError::OpenSSLError(_) => {
                HTTPResponseError::InternalServerError(Some(
                    "Error in the OpenSSL library when verifying a transaction"
                        .to_string(),
                ))
            }
            // TODO Should move both of those to another error enum, maybe client and server errors
            e @ (TransactionError::InsufficientFunds
            | TransactionError::ConnectionError(_)) => {
                HTTPResponseError::InternalServerError(Some(e.to_string()))
            }
            e => HTTPResponseError::BadRequest(Some(e.to_string())),
        },
        e @ CleytonError::BlockError(_) => {
            HTTPResponseError::BadRequest(Some(e.to_string()))
        }
        CleytonError::OpenSslErrorStack(_) => {
            HTTPResponseError::InternalServerError(Some(
                "Error in the OpenSSL library when verifying a transaction"
                    .to_string(),
            ))
        }
        _ => HTTPResponseError::InternalServerError(None),
    }
}

pub fn process_new_transaction(
    transaction: Transaction,
    source: Option<&[u8]>,
    state: Arc<Mutex<NodeState>>,
) -> HTTPResult {
    let connected_nodes = {
        let mut state = state.lock().unwrap();

        if state.transactions_pool.contains(&transaction) {
            return Ok(HTTPResponse::OK(None));
        }

        // Inputs exist and are unspent, signatures are valid, inputs cover outputs
        state
            .chain
            .validate_transaction(&transaction)
            .map_err(validation_error_to_http)?;

        // Inputs must not be spent already by a transaction waiting in the pool
        let spent_in_pool: HashSet<OutPoint> = state
            .transactions_pool
            .iter()
            .flat_map(|t| t.inputs.iter().map(|input| input.prev))
            .collect();
        if transaction
            .inputs
            .iter()
            .any(|input| spent_in_pool.contains(&input.prev))
        {
            return Err(HTTPResponseError::BadRequest(Some(String::from(
                "Transaction spends an output already spent by a transaction in the pool",
            ))));
        }

        state.transactions_pool.push(transaction.clone());
        state.connected_nodes.clone()
    };

    // The lock is released before talking to the network, and relayed in the background so
    // that the sender doesn't wait for the whole network
    let source = source.map(|s| s.to_vec());
    let relayed = transaction.clone();
    thread::spawn(move || {
        notify_new_transaction(&relayed, &connected_nodes, source.as_deref());
    });

    Ok(HTTPResponse::OK(Some(Content::JSON(json!({
        "msg": "The transaction was added to the pool.",
        "status_code": "200"
    })))))
}
