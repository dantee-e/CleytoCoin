use chrono::{DateTime, Utc};
use openssl::hash::{Hasher, MessageDigest};
use serde::{Deserialize, Serialize};

use super::utils::BLOCK_REWARD;
use super::Chain;
use crate::chain::transaction::Transaction;
use crate::chain::utxo::{OutPoint, PublicKey, TransactionOutput};
use crate::offline::resync::OfflineBlockData;
use std::collections::HashSet;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Block {
    version: u8,
    previous_hash: String,
    pub(crate) transactions: Vec<Transaction>,
    height: u64,
    timestamp: DateTime<Utc>,
    hash: String,
    merkle_root: [u8; 32],
    nonce: u64,
    miner_key: Vec<u8>,
    /// CVRs, deposit authorizations and resynchronizations of offline wallets
    #[serde(default)]
    offline: OfflineBlockData,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct BlockHeader {
    version: u8,
    previous_hash: String,
    height: u64,
    timestamp: DateTime<Utc>,
    merkle_root: [u8; 32],
    nonce: u64,
    miner_key: Vec<u8>,
}

impl Block {
    pub fn hash(&self) -> String {
        self.hash.clone()
    }

    pub fn height(&self) -> u64 {
        self.height
    }

    pub fn to_header(&self) -> BlockHeader {
        BlockHeader {
            version: self.version,
            previous_hash: self.previous_hash.clone(),
            height: self.height,
            timestamp: self.timestamp,
            merkle_root: self.merkle_root,
            nonce: self.nonce,
            miner_key: self.miner_key.clone(),
        }
    }

    pub fn previous_hash(&self) -> String {
        self.previous_hash.clone()
    }

    pub fn transactions(&self) -> &[Transaction] {
        &self.transactions
    }

    pub fn timestamp(&self) -> DateTime<Utc> {
        self.timestamp
    }

    pub fn merkle_root(&self) -> [u8; 32] {
        self.merkle_root
    }

    /// DER of the key of the node that mined the block. Empty for the genesis and test blocks.
    pub fn miner_key(&self) -> &[u8] {
        &self.miner_key
    }

    /// Whether the hash starts with `difficulty` hex zeros
    pub fn meets_difficulty(&self, difficulty: u8) -> bool {
        self.hash
            .bytes()
            .take(difficulty as usize)
            .filter(|c| *c == b'0')
            .count()
            == difficulty as usize
    }

    pub fn offline_data(&self) -> &OfflineBlockData {
        &self.offline
    }

    /// Sets the offline data of a block that wasn't mined yet (the hash changes)
    pub fn set_offline_data(&mut self, offline: OfflineBlockData) {
        self.offline = offline;
        self.hash = self.calculate_hash();
    }

    fn offline_hash(&self) -> String {
        if self.offline.is_empty() {
            return String::new();
        }
        let serialized = serde_json::to_vec(&self.offline)
            .expect("Couldn't serialize the block's offline data");
        hex::encode(openssl::sha::sha256(&serialized))
    }

    pub fn is_genesis(&self) -> bool {
        self.height == 1
    }

    /// This merkle tree does not work the same way as the bitcoin core one. If the number of
    /// leaves is not a power of two, it copies the last transaction's hash until we have enough
    /// leaves for a binary tree, and then it collapses the tree into the root, which is then
    /// returned.
    pub(crate) fn calculate_merkle_root(
        transactions: &[Transaction],
    ) -> [u8; 32] {
        if transactions.is_empty() {
            return [0; 32];
        }
        // This gets the closest bigger power of 2
        let log_2 = f32::log2(transactions.len() as f32);
        let mut closest_log_2: u32 = log_2 as u32;
        if log_2 > closest_log_2 as f32 {
            closest_log_2 += 1;
        }
        let mut closest_pow_2 = 2usize.pow(closest_log_2);

        // Runs first time to populate the hash_vec with the hash of all transactions
        let mut hash_vec = (0..closest_pow_2)
            .map(|i| {
                let transaction_hash = {
                    // If index is over the size of transactions, gets last transactions txid instead
                    match transactions.get(i) {
                        Some(transaction) => transaction,
                        None => transactions.last().unwrap(),
                    }
                    .txid()
                };
                transaction_hash
            })
            .collect::<Vec<[u8; 32]>>();

        // Fuck recursion
        let result: [u8; 32];
        loop {
            if closest_pow_2 == 1 {
                result = hash_vec[0];
                break;
            }

            for i in (0..closest_pow_2).step_by(2) {
                // gets either the hashes in the right index or the last hash on the hash_vec
                let (hash_1, hash_2) = {
                    (
                        match hash_vec.get(i) {
                            Some(hash) => hash,
                            None => hash_vec.last().unwrap(),
                        },
                        match hash_vec.get(i + 1) {
                            Some(hash) => hash,
                            None => hash_vec.last().unwrap(),
                        },
                    )
                };
                let mut hasher = Hasher::new(MessageDigest::sha256()).unwrap();
                hasher.update(hash_1).unwrap();
                hasher.update(hash_2).unwrap();
                hash_vec[i / 2] =
                    hasher.finish().unwrap().as_ref().try_into().unwrap();
            }
            closest_pow_2 /= 2;
        }
        result
    }

    /// Uses the stored merkle root, so mining doesn't rebuild the tree on every nonce.
    /// `Chain::validate_block` checks the root matches the transactions.
    pub fn calculate_hash(&self) -> String {
        self.calculate_hash_with(&self.offline_hash())
    }

    /// `offline_hash` is computed once by the miner instead of on every nonce
    fn calculate_hash_with(&self, offline_hash: &str) -> String {
        let merkle_root = self.merkle_root;

        let serialized = serde_json::to_string(&(
            ("BEGIN::BEGIN_VERSION::", &self.version, "::END_VERSION::"),
            "BEGIN_PREVIOUS_HASH::",
            &self.previous_hash,
            "::END_PREVIOUS_HASH::BEGIN_TRANSACTIONS::",
            "BEGIN_OF_TRANSACTION::",
            merkle_root,
            "::END_OF_TRANSACTION",
            "::END_TRANSACTIONS::BEGIN_INDEX::",
            &self.height,
            "::END_INDEX::BEGIN_TIMESTAMP::",
            &self.timestamp.to_string(),
            "::END_TIMESTAMP::BEGIN_NONCE::",
            &self.nonce,
            (
                "::END_NONCE::BEGIN_MINER::",
                hex::encode(&self.miner_key),
                "::END_MINER::BEGIN_OFFLINE::",
                offline_hash,
                "::END_OFFLINE::END",
            ),
        ))
        .expect("Coudn't serialize the block to create the hash");

        // println!("behold the serialized block:\n{serialized}");

        let mut hasher = Hasher::new(MessageDigest::sha256()).unwrap();
        hasher.update(serialized.as_bytes()).unwrap();
        let result = hasher.finish().unwrap();

        hex::encode(result) // Converts bytes to a hex string
    }

    pub fn new(
        chain: &mut Chain,
        transactions: Vec<Transaction>,
        miner_key: Vec<u8>,
    ) -> Block {
        Self::new_at(chain, transactions, miner_key)
    }

    /// Unmined block on top of `chain`
    pub fn new_at(
        chain: &Chain,
        transactions: Vec<Transaction>,
        miner_key: Vec<u8>,
    ) -> Block {
        let previous_hash = chain.get_last_hash();
        let index = chain.get_last_index() + 1;
        let timestamp = Utc::now();
        let merkle_root = Self::calculate_merkle_root(&transactions);

        let mut block = Self {
            version: 1,
            previous_hash,
            transactions,
            height: index,
            timestamp,
            hash: String::new(),
            merkle_root,
            nonce: 0, // temporary so that we can calculate hash
            miner_key,
            offline: OfflineBlockData::default(),
        };

        block.hash = block.calculate_hash();

        block
    }

    /// The genesis block holds a single coinbase transaction creating `genesis_outputs`
    pub fn genesis_block(genesis_outputs: Vec<TransactionOutput>) -> Self {
        let transactions_vec = vec![Transaction::coinbase(1, genesis_outputs)];

        let merkle_root = Block::calculate_merkle_root(&transactions_vec);
        Self {
            version: 1,
            previous_hash: String::from("Foguete nao da re"),
            transactions: transactions_vec,
            height: 1,
            // Fixed, so every node started with the same genesis outputs has the same genesis
            timestamp: DateTime::from_timestamp(1231006505, 0).unwrap(),
            hash: String::from(
                "The_Times_03_Jan_2009_Chancellor_on_brink_of_second_bailout_for_banks",
            ),
            merkle_root,
            nonce: 0,
            miner_key: Vec::new(),
            offline: OfflineBlockData::default(),
        }
    }

    pub fn mine_block(self, difficulty: u8) -> Self {
        self.mine_block_until(difficulty, || false)
            .expect("Mining can't be stopped without a stop condition")
    }

    /// Increments the nonce until the hash meets the difficulty. `should_stop` is checked every
    /// few thousand attempts (e.g. a new block arrived, so this one is outdated); when it returns
    /// true mining is abandoned and None is returned.
    pub fn mine_block_until(
        mut self,
        difficulty: u8,
        should_stop: impl Fn() -> bool,
    ) -> Option<Self> {
        const CHECK_EVERY: u64 = 4096;

        // Shouldnt it be checked if the block is a candidate?

        let offline_hash = self.offline_hash();
        self.hash = self.calculate_hash_with(&offline_hash);
        while !self.meets_difficulty(difficulty) {
            self.nonce += 1;
            if self.nonce.is_multiple_of(CHECK_EVERY) && should_stop() {
                return None;
            }
            self.hash = self.calculate_hash_with(&offline_hash);
        }

        Some(self)
    }

    /// Unmined block on top of `chain` with as many of `pool`'s transactions as are valid
    /// together, in order, plus a coinbase paying the reward and the fees to `miner`
    pub fn candidate(
        chain: &Chain,
        pool: &[Transaction],
        miner: &PublicKey,
    ) -> Block {
        let mut utxos = chain.utxos.clone();
        let mut offline = chain.offline.clone();
        let height = chain.get_last_index() + 1;
        let mut fees: u64 = 0;
        let mut selected = Vec::new();
        let mut spent: HashSet<OutPoint> = HashSet::new();

        for transaction in pool {
            if transaction
                .inputs
                .iter()
                .any(|input| spent.contains(&input.prev))
            {
                continue;
            }
            if let Ok(fee) =
                chain.validate_transaction_in(transaction, &utxos, &offline)
            {
                spent.extend(transaction.inputs.iter().map(|input| input.prev));
                offline.apply_transaction(transaction, height);
                utxos.apply(transaction);
                fees = fees.saturating_add(fee);
                selected.push(transaction.clone());
            }
        }

        let coinbase = Transaction::coinbase(
            height,
            vec![TransactionOutput::new(
                BLOCK_REWARD.saturating_add(fees),
                miner.clone(),
            )],
        );

        let mut transactions = vec![coinbase];
        transactions.extend(selected);

        Self::new_at(chain, transactions, miner.0.clone())
    }

    pub fn test_block(chain: &Chain) -> Self {
        let previous_hash = chain.get_last_hash();
        let index = chain.get_last_index() + 1;
        let timestamp = Utc::now();

        let transactions = vec![
            Transaction::default(),
            Transaction::default(),
            Transaction::default(),
        ];

        let merkle_root = Block::calculate_merkle_root(&transactions);

        let mut block = Self {
            version: 1,
            previous_hash,
            transactions,
            height: index,
            timestamp,
            hash: String::new(),
            merkle_root,
            nonce: 0, // temporary so that we can calculate hash
            miner_key: Vec::new(),
            offline: OfflineBlockData::default(),
        };

        block.hash = block.calculate_hash();

        block
    }
}
