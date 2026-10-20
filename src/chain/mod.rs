pub mod block;
pub mod ordered_vector;
pub mod transaction;
pub mod utils;
pub mod utxo;
pub mod wallet;
mod wallet_pk;

use block::Block;
use serde::{Deserialize, Serialize};

use crate::chain::{
    block::BlockHeader,
    ordered_vector::OrderedVec,
    transaction::Transaction,
    utils::{BLOCK_REWARD, PROOF_OF_WORK_DIFFICULTY},
    utxo::{OutPoint, PublicKey, TransactionOutput, UtxoSet, UTXO},
    wallet::Wallet,
};
use crate::error_handling::{BlockError, CleytoResult, TransactionError};
use crate::offline::resync::OfflineState;
use std::collections::{HashMap, HashSet};

fn default_difficulty() -> u8 {
    PROOF_OF_WORK_DIFFICULTY
}

#[derive(Default, Serialize, Deserialize, Clone)]
pub struct Chain {
    pub blocks: Vec<block::Block>,
    /// Every unspent output, updated as blocks are added
    pub utxos: UtxoSet,
    /// Leading hex zeros every mined block hash needs
    #[serde(default = "default_difficulty")]
    pub difficulty: u8,
    /// Frozen coins, deposits, authorizations and CVRs, updated as blocks are added
    #[serde(default)]
    pub offline: OfflineState,
}

impl Chain {
    pub fn new(genesis_outputs: Vec<TransactionOutput>) -> Self {
        Self::with_difficulty(genesis_outputs, PROOF_OF_WORK_DIFFICULTY)
    }

    pub fn with_difficulty(
        genesis_outputs: Vec<TransactionOutput>,
        difficulty: u8,
    ) -> Self {
        let mut chain = Self {
            blocks: Vec::new(),
            utxos: UtxoSet::default(),
            difficulty,
            offline: OfflineState::default(),
        };
        chain.create_genesis_block(genesis_outputs);
        chain
    }

    /// Rebuilds a chain from its blocks, validating every block after the genesis. Used to check
    /// a chain received from another node before adopting it.
    pub fn from_blocks(
        blocks: Vec<Block>,
        difficulty: u8,
    ) -> CleytoResult<Self> {
        let mut blocks = blocks.into_iter();
        let genesis = blocks.next().ok_or(BlockError::WrongGenesis)?;
        if !genesis.is_genesis() {
            Err(BlockError::WrongGenesis)?
        }

        let mut chain = Self {
            blocks: Vec::new(),
            utxos: UtxoSet::default(),
            difficulty,
            offline: OfflineState::default(),
        };
        chain.add_block_unchecked(genesis);
        for block in blocks {
            chain.try_add_block(block)?;
        }
        Ok(chain)
    }

    pub fn genesis(&self) -> &Block {
        self.blocks
            .first()
            .expect("Chain was created without genesis_block")
    }

    pub fn contains_block(&self, hash: &str) -> bool {
        self.blocks.iter().any(|block| block.hash() == hash)
    }

    /// Validates the block and adds it on top of the chain
    pub fn try_add_block(&mut self, block: Block) -> CleytoResult<()> {
        self.validate_block(&block)?;
        self.add_block_unchecked(block);
        Ok(())
    }

    /// Checks the block can go on top of the chain: links to the last block, has a valid hash
    /// meeting the difficulty, a correct merkle root, a coinbase not bigger than the reward
    /// plus the fees and only transactions valid in order (so no double spends inside it)
    pub fn validate_block(&self, block: &Block) -> CleytoResult<()> {
        if block.previous_hash() != self.get_last_hash() {
            Err(BlockError::WrongPreviousHash)?
        }
        if block.height() != self.get_last_index() + 1 {
            Err(BlockError::WrongHeight)?
        }
        if block.calculate_hash() != block.hash() {
            Err(BlockError::WrongHash)?
        }
        if !block.meets_difficulty(self.difficulty) {
            Err(BlockError::InsufficientProofOfWork)?
        }
        if Block::calculate_merkle_root(block.transactions())
            != block.merkle_root()
        {
            Err(BlockError::WrongMerkleRoot)?
        }

        let (coinbase, transactions) = block
            .transactions()
            .split_first()
            .ok_or(BlockError::MissingCoinbase)?;
        if !coinbase.is_coinbase()
            || coinbase.coinbase_height != Some(block.height())
        {
            Err(BlockError::MissingCoinbase)?
        }

        let mut utxos = self.utxos.clone();
        let mut offline = self.offline.clone();
        let mut fees: u64 = 0;
        for (index, transaction) in transactions.iter().enumerate() {
            if transaction.is_coinbase() || transaction.inputs.is_empty() {
                Err(BlockError::MisplacedCoinbase)?
            }
            let fee = self
                .validate_transaction_in(transaction, &utxos, &offline)
                .map_err(|e| match e {
                    crate::error_handling::CleytonError::TransactionError(
                        e,
                    ) => BlockError::InvalidTransaction(index + 1, e).into(),
                    e => e,
                })?;
            offline.apply_transaction(transaction, block.height());
            utxos.apply(transaction);
            fees = fees.saturating_add(fee);
        }
        utxos.apply(coinbase);

        Self::apply_offline_data(
            block,
            &mut utxos,
            &mut offline,
            &self.blocks_mined_by(),
        )?;

        let coinbase_value = TransactionOutput::checked_sum(&coinbase.outputs)
            .ok_or(BlockError::CoinbaseTooBig)?;
        if coinbase_value > BLOCK_REWARD.saturating_add(fees) {
            Err(BlockError::CoinbaseTooBig)?
        }

        Ok(())
    }

    /// How many blocks each miner key mined on this chain
    pub fn blocks_mined_by(&self) -> HashMap<PublicKey, usize> {
        let mut count = HashMap::new();
        for block in &self.blocks {
            if !block.miner_key().is_empty() {
                *count
                    .entry(PublicKey(block.miner_key().to_vec()))
                    .or_insert(0) += 1;
            }
        }
        count
    }

    /// Transactions of `pool` that are still valid on this chain, together and in order. Used
    /// after adding blocks, which may have spent the pool's inputs.
    pub fn filter_valid_pool(&self, pool: &[Transaction]) -> Vec<Transaction> {
        let mut utxos = self.utxos.clone();
        let mut offline = self.offline.clone();
        let height = self.get_last_index() + 1;
        let mut spent: HashSet<OutPoint> = HashSet::new();
        let mut valid = Vec::new();
        for transaction in pool {
            if transaction
                .inputs
                .iter()
                .any(|input| spent.contains(&input.prev))
            {
                continue;
            }
            if self
                .validate_transaction_in(transaction, &utxos, &offline)
                .is_ok()
            {
                spent.extend(transaction.inputs.iter().map(|input| input.prev));
                offline.apply_transaction(transaction, height);
                utxos.apply(transaction);
                valid.push(transaction.clone());
            }
        }
        valid
    }

    /// Adds block without checking anything
    pub fn add_block_unchecked(&mut self, block: Block) {
        for transaction in &block.transactions {
            self.offline.apply_transaction(transaction, block.height());
            self.utxos.apply(transaction);
        }
        let mined = self.blocks_mined_by();
        // Invalid offline data is skipped, it would have been rejected by validate_block
        let _ = Self::apply_offline_data(
            &block,
            &mut self.utxos,
            &mut self.offline,
            &mined,
        );
        self.blocks.push(block);
    }

    /// Checks and applies the offline data of a block (after its transactions) to the given
    /// state: new CVRs, deposit authorizations and resynchronizations, in this order
    fn apply_offline_data(
        block: &Block,
        utxos: &mut UtxoSet,
        offline: &mut OfflineState,
        mined: &HashMap<PublicKey, usize>,
    ) -> Result<(), BlockError> {
        let data = block.offline_data();
        for record in &data.network_keys {
            offline
                .check_network_key(record, mined)
                .map_err(BlockError::InvalidOfflineData)?;
            offline.network_keys.push(record.clone());
        }
        for authorization in &data.authorizations {
            offline
                .check_authorization(authorization, block.height())
                .map_err(BlockError::InvalidOfflineData)?;
            offline.apply_authorization(authorization.clone());
        }
        for resync in &data.resyncs {
            offline
                .settle_resync(resync, utxos)
                .map_err(BlockError::InvalidOfflineData)?;
        }
        Ok(())
    }

    pub fn create_genesis_block(
        &mut self,
        genesis_outputs: Vec<TransactionOutput>,
    ) -> Block {
        let genesis = Block::genesis_block(genesis_outputs);
        self.add_block_unchecked(genesis.clone());
        genesis
    }

    /// Checks the transaction against the current UTXO set. Returns its fee.
    pub fn validate_transaction(
        &self,
        transaction: &Transaction,
    ) -> CleytoResult<u64> {
        self.validate_transaction_with(transaction, &self.utxos)
    }

    /// Same as `validate_transaction`, against another UTXO set (e.g. the chain's set with the
    /// earlier transactions of a block applied)
    pub fn validate_transaction_with(
        &self,
        transaction: &Transaction,
        utxos: &UtxoSet,
    ) -> CleytoResult<u64> {
        self.validate_transaction_in(transaction, utxos, &self.offline)
    }

    /// Same as `validate_transaction`, against other UTXO and offline states. Besides the
    /// signatures and values, checks the offline rules: frozen coins can't be spent and
    /// offline transactions can only come in through a resynchronization.
    pub fn validate_transaction_in(
        &self,
        transaction: &Transaction,
        utxos: &UtxoSet,
        offline: &OfflineState,
    ) -> CleytoResult<u64> {
        if transaction.is_coinbase() {
            Err(TransactionError::NoInputs)?
        }
        offline.check_transaction(transaction)?;
        transaction.verify(utxos)
    }

    pub fn utxos_owned_by(&self, owner: &PublicKey) -> Vec<UTXO> {
        self.utxos.owned_by(owner)
    }

    /// Replaces the wallet's available UTXOs with the ones it owns on this chain
    pub fn load_wallet_utxos(&self, wallet: &mut Wallet) {
        wallet.available_utxos =
            OrderedVec::from(self.utxos_owned_by(&wallet.to_public_key()));
    }

    pub fn get_last_hash(&self) -> String {
        self.blocks
            .last()
            .expect("Chain was created without genesis_block")
            .hash()
    }

    pub fn get_last_index(&self) -> u64 {
        self.blocks
            .last()
            .expect("Chain was created without genesis_block")
            .height()
    }

    pub fn find_block_from_header(
        &self,
        header: BlockHeader,
    ) -> Option<&Block> {
        self.blocks.iter().find(|b| b.to_header() == header)
    }
}

pub mod testing {
    use super::Chain;
    use crate::chain::block::Block;
    use crate::chain::utxo::{PublicKey, TransactionInput, TransactionOutput};
    use crate::chain::{
        transaction::Transaction,
        wallet::{Wallet, WalletPK},
    };

    /// Builds a transaction spending every coin `owner` has on `chain` into `outputs`, signs it
    /// and checks it is valid against the chain.
    pub fn spend_all(
        chain: &Chain,
        owner: &(Wallet, WalletPK),
        outputs: Vec<TransactionOutput>,
    ) -> Transaction {
        let coins = chain.utxos_owned_by(&owner.0.to_public_key());
        let mut transaction =
            Transaction::new(TransactionInput::from_utxos(&coins), outputs)
                .unwrap();

        owner
            .1
            .sign_all_owned_inputs_in_transaction(&mut transaction, &coins)
            .unwrap();

        chain.validate_transaction(&transaction).unwrap();
        transaction
    }

    /// Difficulty used by tests, so that mining takes a few milliseconds
    pub const TEST_DIFFICULTY: u8 = 1;

    /// Mines the next valid block of `chain` with the valid transactions of `pool`, paying the
    /// reward to `miner`. Doesn't add it to the chain.
    pub fn mine_next(
        chain: &Chain,
        pool: &[Transaction],
        miner: &PublicKey,
    ) -> Block {
        Block::candidate(chain, pool, miner).mine_block(chain.difficulty)
    }

    pub fn test_chain() -> Chain {
        let wallet_1 = Wallet::new();
        let wallet_2 = Wallet::new();
        let wallet_3 = Wallet::new();
        let wallet_4 = Wallet::new();
        let wallet_5 = Wallet::new();

        // --- Genesis: wallet_1 receives 100000 ---
        let mut chain =
            Chain::new(vec![TransactionOutput::new(100000, &wallet_1.0)]);

        // --- Block 1: wallet_1 splits 100000 evenly to itself and wallet_2 ---
        let transaction_1 = spend_all(
            &chain,
            &wallet_1,
            vec![
                TransactionOutput::new(50000, &wallet_1.0),
                TransactionOutput::new(50000, &wallet_2.0),
            ],
        );
        let block_1 = Block::new(&mut chain, vec![transaction_1], Vec::new());
        chain.add_block_unchecked(block_1);

        // --- Block 2: wallet_1 sends 50000 to wallet_3,
        //              wallet_2 sends 50000 split to wallet_3 and wallet_4 ---
        let transaction_2 = spend_all(
            &chain,
            &wallet_1,
            vec![TransactionOutput::new(50000, &wallet_3.0)],
        );
        let transaction_3 = spend_all(
            &chain,
            &wallet_2,
            vec![
                TransactionOutput::new(25000, &wallet_3.0),
                TransactionOutput::new(25000, &wallet_4.0),
            ],
        );
        let block_2 = Block::new(
            &mut chain,
            vec![transaction_2, transaction_3],
            Vec::new(),
        );
        chain.add_block_unchecked(block_2);

        // --- Block 3: wallet_3 consolidates its 75000 and sends it all to wallet_5,
        //              wallet_4 sends 25000 split to wallet_1 and wallet_5 ---
        let transaction_4 = spend_all(
            &chain,
            &wallet_3,
            vec![TransactionOutput::new(75000, &wallet_5.0)],
        );
        let transaction_5 = spend_all(
            &chain,
            &wallet_4,
            vec![
                TransactionOutput::new(10000, &wallet_1.0),
                TransactionOutput::new(15000, &wallet_5.0),
            ],
        );
        let block_3 = Block::new(
            &mut chain,
            vec![transaction_4, transaction_5],
            Vec::new(),
        );
        chain.add_block_unchecked(block_3);

        // --- Block 4: wallet_5 distributes its 90000 back to everyone ---
        let transaction_6 = spend_all(
            &chain,
            &wallet_5,
            vec![
                TransactionOutput::new(20000, &wallet_1.0),
                TransactionOutput::new(20000, &wallet_2.0),
                TransactionOutput::new(20000, &wallet_3.0),
                TransactionOutput::new(20000, &wallet_4.0),
                TransactionOutput::new(10000, &wallet_5.0),
            ],
        );
        let block_4 = Block::new(&mut chain, vec![transaction_6], Vec::new());
        chain.add_block_unchecked(block_4);

        chain
    }
}
