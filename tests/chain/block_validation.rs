use std::collections::HashSet;

use cleyto_coin::chain::block::Block;
use cleyto_coin::chain::testing::{mine_next, spend_all, TEST_DIFFICULTY};
use cleyto_coin::chain::transaction::Transaction;
use cleyto_coin::chain::utils::BLOCK_REWARD;
use cleyto_coin::chain::utxo::{TransactionOutput, UTXO};
use cleyto_coin::chain::wallet::{Wallet, WalletPK};
use cleyto_coin::chain::Chain;
use cleyto_coin::error_handling::{BlockError, CleytonError};
use cleyto_coin::node::NodeState;

fn funded_chain() -> (Chain, (Wallet, WalletPK), Wallet) {
    let owner = Wallet::new();
    let (miner, _) = Wallet::new();
    let chain = Chain::with_difficulty(
        vec![TransactionOutput::new(1000, &owner.0)],
        TEST_DIFFICULTY,
    );
    (chain, owner, miner)
}

fn block_error(result: Result<(), CleytonError>) -> BlockError {
    match result {
        Err(CleytonError::BlockError(e)) => e,
        Err(e) => panic!("expected a block error, got {e:?}"),
        Ok(()) => panic!("expected a block error, the block was accepted"),
    }
}

#[test]
fn mined_block_is_valid_and_pays_reward_plus_fees() {
    let (mut chain, owner, miner) = funded_chain();
    let (receiver, _) = Wallet::new();

    // 900 out of 1000: 100 of fee
    let transaction =
        spend_all(&chain, &owner, vec![TransactionOutput::new(900, &receiver)]);
    let block = mine_next(&chain, &[transaction], &miner.to_public_key());
    assert!(block.meets_difficulty(TEST_DIFFICULTY));
    chain.try_add_block(block).unwrap();

    assert_eq!(
        UTXO::sum(&chain.utxos_owned_by(&miner.to_public_key())),
        BLOCK_REWARD + 100
    );
    assert_eq!(chain.blocks_mined_by()[&miner.to_public_key()], 1);
}

#[test]
fn candidate_skips_invalid_and_double_spending_transactions() {
    let (chain, owner, miner) = funded_chain();
    let (receiver, _) = Wallet::new();

    let first = spend_all(
        &chain,
        &owner,
        vec![TransactionOutput::new(1000, &receiver)],
    );
    let double_spend =
        spend_all(&chain, &owner, vec![TransactionOutput::new(999, &receiver)]);
    let unknown_coin = Transaction::default();

    let block = Block::candidate(
        &chain,
        &[first.clone(), double_spend, unknown_coin],
        &miner.to_public_key(),
    );
    // coinbase + first
    assert_eq!(block.transactions().len(), 2);
    assert_eq!(block.transactions()[1], first);
}

#[test]
fn reject_blocks_breaking_the_rules() {
    let (chain, owner, miner) = funded_chain();
    let (receiver, _) = Wallet::new();
    let miner_key = miner.to_public_key();

    // Wrong parent
    let mut other = Chain::with_difficulty(vec![], TEST_DIFFICULTY);
    other
        .try_add_block(mine_next(&other, &[], &miner_key))
        .unwrap();
    let orphan = mine_next(&other, &[], &miner_key);
    assert!(matches!(
        block_error(chain.validate_block(&orphan)),
        BlockError::WrongPreviousHash
    ));

    // Coinbase paying more than the reward
    let greedy = Transaction::coinbase(
        2,
        vec![TransactionOutput::new(BLOCK_REWARD + 1, miner_key.clone())],
    );
    let block = Block::new_at(&chain, vec![greedy], miner_key.0.clone())
        .mine_block(TEST_DIFFICULTY);
    assert!(matches!(
        block_error(chain.validate_block(&block)),
        BlockError::CoinbaseTooBig
    ));

    // No coinbase
    let transaction = spend_all(
        &chain,
        &owner,
        vec![TransactionOutput::new(1000, &receiver)],
    );
    let block =
        Block::new_at(&chain, vec![transaction.clone()], miner_key.0.clone())
            .mine_block(TEST_DIFFICULTY);
    assert!(matches!(
        block_error(chain.validate_block(&block)),
        BlockError::MissingCoinbase
    ));

    // The same coin spent twice in the block
    let double_spend =
        spend_all(&chain, &owner, vec![TransactionOutput::new(999, &receiver)]);
    let coinbase = Transaction::coinbase(
        2,
        vec![TransactionOutput::new(BLOCK_REWARD, miner_key.clone())],
    );
    let block = Block::new_at(
        &chain,
        vec![coinbase, transaction, double_spend],
        miner_key.0.clone(),
    )
    .mine_block(TEST_DIFFICULTY);
    assert!(matches!(
        block_error(chain.validate_block(&block)),
        BlockError::InvalidTransaction(2, _)
    ));

    // Tampered after mining: the hash no longer matches
    let mut tampered: serde_json::Value =
        serde_json::to_value(mine_next(&chain, &[], &miner_key)).unwrap();
    tampered["nonce"] =
        serde_json::json!(tampered["nonce"].as_u64().unwrap() + 1);
    let tampered: Block = serde_json::from_value(tampered).unwrap();
    assert!(matches!(
        block_error(chain.validate_block(&tampered)),
        BlockError::WrongHash
    ));
}

/// Two miners extend the same chain at the same time. The fork is resolved in favour of the
/// longest branch, and the transactions of the dropped blocks go back to the pool.
#[test]
fn longest_chain_wins_conflict() {
    let (chain, owner, miner_a) = funded_chain();
    let (miner_b, _) = Wallet::new();
    let (receiver, _) = Wallet::new();

    let transaction = spend_all(
        &chain,
        &owner,
        vec![TransactionOutput::new(1000, &receiver)],
    );

    // Branch A: one block with the transaction
    let mut branch_a = chain.clone();
    branch_a
        .try_add_block(mine_next(
            &branch_a,
            std::slice::from_ref(&transaction),
            &miner_a.to_public_key(),
        ))
        .unwrap();

    // Branch B: two empty blocks
    let mut branch_b = chain.clone();
    for _ in 0..2 {
        branch_b
            .try_add_block(mine_next(&branch_b, &[], &miner_b.to_public_key()))
            .unwrap();
    }

    // B's blocks are valid as a whole chain
    let rebuilt =
        Chain::from_blocks(branch_b.blocks.clone(), TEST_DIFFICULTY).unwrap();
    assert_eq!(rebuilt.get_last_hash(), branch_b.get_last_hash());

    // A node on branch A adopts B, its transaction goes back to the pool
    let mut state = NodeState::new(true, branch_a, Vec::new(), HashSet::new());
    state.replace_chain(rebuilt);
    assert_eq!(state.chain().blocks.len(), 3);
    assert_eq!(state.transactions_pool(), &vec![transaction]);
    assert!(state
        .chain()
        .utxos_owned_by(&miner_a.to_public_key())
        .is_empty());
}

#[test]
fn chain_with_an_invalid_block_is_rejected() {
    let (mut chain, _, miner) = funded_chain();
    chain
        .try_add_block(mine_next(&chain, &[], &miner.to_public_key()))
        .unwrap();

    // Added without validation
    let unmined = Block::candidate(&chain, &[], &miner.to_public_key());
    let mut blocks = chain.blocks.clone();
    blocks.push(unmined);

    // Difficulty 1 is met by chance 1 in 16 times, checked with a higher one
    assert!(Chain::from_blocks(blocks, 8).is_err());
}

#[test]
fn every_node_has_the_same_genesis() {
    assert_eq!(
        Chain::new(vec![]).genesis().to_header(),
        Chain::new(vec![]).genesis().to_header()
    );
}
