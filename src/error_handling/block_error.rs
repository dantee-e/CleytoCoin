use std::fmt;

use super::TransactionError;

#[derive(Debug)]
pub enum BlockError {
    WrongPreviousHash,
    WrongHeight,
    WrongHash,
    InsufficientProofOfWork,
    WrongMerkleRoot,
    MissingCoinbase,
    MisplacedCoinbase,
    CoinbaseTooBig,
    InvalidTransaction(usize, TransactionError),
    WrongGenesis,
    InvalidOfflineData(String),
}

impl fmt::Display for BlockError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            BlockError::WrongPreviousHash => {
                write!(
                    f,
                    "The block doesn't point to the last block of the chain"
                )
            }
            BlockError::WrongHeight => {
                write!(f, "The block has the wrong height")
            }
            BlockError::WrongHash => {
                write!(f, "The block's hash doesn't match its contents")
            }
            BlockError::InsufficientProofOfWork => {
                write!(f, "The block's hash doesn't meet the difficulty")
            }
            BlockError::WrongMerkleRoot => {
                write!(
                    f,
                    "The block's merkle root doesn't match its transactions"
                )
            }
            BlockError::MissingCoinbase => {
                write!(
                    f,
                    "The first transaction of the block is not a coinbase"
                )
            }
            BlockError::MisplacedCoinbase => {
                write!(
                    f,
                    "Only the first transaction of a block can be a coinbase"
                )
            }
            BlockError::CoinbaseTooBig => {
                write!(
                    f,
                    "The coinbase creates more than the reward plus the fees"
                )
            }
            BlockError::InvalidTransaction(index, e) => {
                write!(f, "Transaction {index} of the block is invalid: {e}")
            }
            BlockError::WrongGenesis => {
                write!(f, "The chain starts from a different genesis block")
            }
            BlockError::InvalidOfflineData(reason) => {
                write!(
                    f,
                    "The block has invalid offline payment data: {reason}"
                )
            }
        }
    }
}
impl std::error::Error for BlockError {}
