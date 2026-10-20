use std::collections::HashSet;
use std::sync::{Arc, Mutex};

use cleyto_coin::chain::block::Block;
use cleyto_coin::chain::testing::{mine_next, spend_all, TEST_DIFFICULTY};
use cleyto_coin::chain::utils::BLOCK_REWARD;
use cleyto_coin::chain::utxo::{TransactionOutput, UTXO};
use cleyto_coin::chain::wallet::Wallet;
use cleyto_coin::chain::Chain;
use cleyto_coin::node::{GetDataMessage, Message, NodeState};

use crate::mock_stream::{request, request_with_response};

fn state_with(chain: Chain) -> Arc<Mutex<NodeState>> {
    Arc::new(Mutex::new(NodeState::new(
        true,
        chain,
        Vec::new(),
        HashSet::new(),
    )))
}

fn post_message(
    message: &Message,
    state: &Arc<Mutex<NodeState>>,
) -> crate::mock_stream::MockResponse {
    let body = serde_json::to_string(message).unwrap();
    request_with_response("POST", "/messages", Some(&body), state.clone())
}

/// A node whose genesis gives 1000 to `sender`, and the next block for that
/// node, mined by `miner`: `sender` pays 600 to `receiver` and keeps 400 as change
fn node_and_next_block(
) -> (Arc<Mutex<NodeState>>, Block, Wallet, Wallet, Wallet) {
    let sender = Wallet::new();
    let (receiver, _) = Wallet::new();
    let (miner, _) = Wallet::new();
    let chain = Chain::with_difficulty(
        vec![TransactionOutput::new(1000, &sender.0)],
        TEST_DIFFICULTY,
    );

    let transaction = spend_all(
        &chain,
        &sender,
        vec![
            TransactionOutput::new(600, &receiver),
            TransactionOutput::new(400, &sender.0),
        ],
    );

    // Mined on the node's chain without adding it, so the node doesn't have the block yet
    let block = mine_next(&chain, &[transaction], &miner.to_public_key());

    (state_with(chain), block, sender.0, receiver, miner)
}

fn balance(state: &Arc<Mutex<NodeState>>, wallet: &Wallet) -> u64 {
    UTXO::sum(
        &state
            .lock()
            .unwrap()
            .chain()
            .utxos_owned_by(&wallet.to_public_key()),
    )
}

#[tokio::test]
async fn send_new_block() {
    let (state, block, sender, receiver, miner) = node_and_next_block();
    let body = serde_json::to_string(&Message::Block(block.clone())).unwrap();

    let result = request("POST", "/messages", Some(&body), state.clone()).await;
    assert!(result.is_ok(), "expected Ok, got {:?}", result);

    {
        let state = state.lock().unwrap();
        assert_eq!(state.chain().blocks.len(), 2);
        assert_eq!(state.chain().get_last_hash(), block.hash());
    }

    // The block's transaction was applied to the UTXO set, and the miner got the reward
    assert_eq!(balance(&state, &receiver), 600);
    assert_eq!(balance(&state, &sender), 400);
    assert_eq!(balance(&state, &miner), BLOCK_REWARD);
}

#[tokio::test]
async fn send_same_block_twice() {
    let (state, block, sender, receiver, _) = node_and_next_block();
    let body = serde_json::to_string(&Message::Block(block)).unwrap();

    for _ in 0..2 {
        let result =
            request("POST", "/messages", Some(&body), state.clone()).await;
        assert!(result.is_ok(), "expected Ok, got {:?}", result);
    }

    // Added, and its transaction applied, only once
    assert_eq!(state.lock().unwrap().chain().blocks.len(), 2);
    assert_eq!(balance(&state, &receiver), 600);
    assert_eq!(balance(&state, &sender), 400);
}

#[test]
fn reject_unmined_block() {
    let (state, _, _, _, miner) = node_and_next_block();
    // Difficulty 1 is met by chance 1 in 16 times, so the test uses a harder chain
    let chain = Chain::with_difficulty(vec![], 6);
    let state_hard = state_with(chain.clone());
    let unmined = Block::candidate(&chain, &[], &miner.to_public_key());

    let response = post_message(&Message::Block(unmined), &state_hard);
    assert_eq!(response.status(), 400);
    assert!(response.result.unwrap_err().unwrap().contains("difficulty"));
    assert_eq!(state_hard.lock().unwrap().chain().blocks.len(), 1);
    drop(state);
}

#[test]
fn pool_drops_transactions_spent_by_a_new_block() {
    let (state, block, _, _, _) = node_and_next_block();

    // The block's transaction is also in the pool
    let transaction = block.transactions()[1].clone();
    let response = post_message(&Message::Transaction(transaction), &state);
    assert_eq!(response.status(), 200);
    assert_eq!(state.lock().unwrap().transactions_pool().len(), 1);

    post_message(&Message::Block(block), &state);
    assert!(state.lock().unwrap().transactions_pool().is_empty());
}

#[test]
fn check_block_asks_for_unknown_blocks() {
    let (state, block, _, _, _) = node_and_next_block();

    // Unknown: the node answers asking for the block
    let response =
        post_message(&Message::CheckBlock(block.to_header()), &state);
    assert_eq!(response.status(), 200);
    let answer: Message = serde_json::from_str(response.body()).unwrap();
    assert!(matches!(
        answer,
        Message::GetData(GetDataMessage::Block(header)) if header == block.to_header()
    ));

    // Known: nothing to ask for
    post_message(&Message::Block(block.clone()), &state);
    let response =
        post_message(&Message::CheckBlock(block.to_header()), &state);
    assert_eq!(response.status(), 200);
    assert!(serde_json::from_str::<Message>(response.body()).is_err());
}

#[test]
fn get_data_returns_known_block_and_transaction() {
    let (state, block, _, _, _) = node_and_next_block();
    let transaction = block.transactions()[1].clone();

    post_message(&Message::Transaction(transaction.clone()), &state);
    let response = post_message(
        &Message::GetData(GetDataMessage::Transaction(transaction.to_header())),
        &state,
    );
    assert_eq!(response.status(), 200);
    let returned: cleyto_coin::chain::transaction::Transaction =
        serde_json::from_str(response.body()).unwrap();
    assert_eq!(returned, transaction);

    // Not there yet
    let response = post_message(
        &Message::GetData(GetDataMessage::Block(block.to_header())),
        &state,
    );
    assert_eq!(response.status(), 404);

    post_message(&Message::Block(block.clone()), &state);
    let response = post_message(
        &Message::GetData(GetDataMessage::Block(block.to_header())),
        &state,
    );
    assert_eq!(response.status(), 200);
    let returned: Block = serde_json::from_str(response.body()).unwrap();
    assert_eq!(returned.hash(), block.hash());
}

#[test]
fn check_transaction_asks_for_unknown_transactions() {
    let (state, block, _, _, _) = node_and_next_block();
    let transaction = block.transactions()[1].clone();

    let response = post_message(
        &Message::CheckTransaction(transaction.to_header()),
        &state,
    );
    let answer: Message = serde_json::from_str(response.body()).unwrap();
    assert!(matches!(
        answer,
        Message::GetData(GetDataMessage::Transaction(_))
    ));

    post_message(&Message::Transaction(transaction.clone()), &state);
    let response = post_message(
        &Message::CheckTransaction(transaction.to_header()),
        &state,
    );
    assert!(serde_json::from_str::<Message>(response.body()).is_err());
}

#[test]
fn get_chain_ping_and_get_utxos() {
    let (state, block, sender, _, _) = node_and_next_block();
    post_message(&Message::Block(block.clone()), &state);

    let response = post_message(&Message::GetChain, &state);
    let blocks: Vec<Block> = serde_json::from_str(response.body()).unwrap();
    assert_eq!(blocks.len(), 2);
    assert_eq!(blocks[1].hash(), block.hash());

    assert_eq!(post_message(&Message::Ping, &state).status(), 200);

    let response =
        post_message(&Message::GetUtxos(sender.to_public_key()), &state);
    let utxos: Vec<UTXO> = serde_json::from_str(response.body()).unwrap();
    assert_eq!(UTXO::sum(&utxos), 400);
}

#[test]
fn block_of_a_longer_unknown_chain_is_not_added_directly() {
    let (state, block, _, _, miner) = node_and_next_block();

    // A block two heights ahead: its parent is unknown to the node
    let mut other = state.lock().unwrap().chain().clone();
    other.add_block_unchecked(block);
    let ahead = mine_next(&other, &[], &miner.to_public_key());

    let response = post_message(&Message::Block(ahead), &state);
    assert_eq!(response.status(), 200);
    // The node has no peers to get the missing block from, so the chain stays the same
    assert_eq!(state.lock().unwrap().chain().blocks.len(), 1);
}

#[test]
fn new_node_is_added_once() {
    let state = state_with(Chain::new(vec![]));
    let (node_wallet, _) = Wallet::new();
    let info = cleyto_coin::node::ConnectedNodeInfo {
        public_key: node_wallet.to_pem(),
        address: "127.0.0.1:1".parse().unwrap(),
    };

    for _ in 0..2 {
        let response = post_message(&Message::NewNode(info.clone()), &state);
        assert_eq!(response.status(), 200);
    }
    assert_eq!(state.lock().unwrap().connected_nodes().len(), 1);

    // A key that can't be parsed is rejected
    let invalid = cleyto_coin::node::ConnectedNodeInfo {
        public_key: b"not a key".to_vec(),
        address: "127.0.0.1:2".parse().unwrap(),
    };
    let response = post_message(&Message::NewNode(invalid), &state);
    assert_eq!(response.status(), 400);
    assert_eq!(state.lock().unwrap().connected_nodes().len(), 1);
}
