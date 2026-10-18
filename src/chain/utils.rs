use sha2::{Digest, Sha256};

/// Number of leading hex zeros a block hash needs. Chains can be created with another value,
/// see `Chain::with_difficulty`, which the tests use to mine fast.
pub const PROOF_OF_WORK_DIFFICULTY: u8 = 4;

/// Coins created by the coinbase of every mined block, on top of the fees
pub const BLOCK_REWARD: u64 = 5_000;

/// Number of blocks a node must have mined on the current chain to hold a part of the CAR
pub const MIN_BLOCKS_TO_BE_ELIGIBLE: usize = 1;

/// The CAR is only distributed once there are at least this many eligible nodes (the N of the
/// proposal). Waiting for them makes a Sybil attack expensive.
pub const MIN_NODES_FOR_CAR: usize = 3;

/// Blocks the network waits after a deposit before authorizing it (the B of the proposal), to
/// avoid authorizing a deposit that gets dropped by a fork
pub const DEPOSIT_CONFIRMATIONS: u64 = 2;

/// Threshold t of the (t, n)-threshold scheme: more than two thirds of the participants
pub fn car_threshold(n: usize) -> u16 {
    ((2 * n) / 3 + 1).min(n) as u16
}

pub struct HashedData {
    hash: [u8; 32],
}

impl HashedData {
    pub fn new(data: &[u8]) -> Self {
        let new_data: Result<[u8; 32], _> = data
            .try_into()
            .map_err(|_| "Slice has a different length than 32");
        match new_data {
            Ok(arr) => Self { hash: arr },
            Err(e) => panic!("Couldnt convert data to fit into HashedData object\nError: {e}"),
        }
    }
    pub fn from_string(str: &String) -> Self {
        let mut hasher = Sha256::new();
        hasher.update(str.as_bytes());
        let hash_result = hasher.finalize(); // GenericArray<u8, 32>
        Self {
            hash: hash_result.into(), // GenericArray to [u8; 32]
        }
    }

    pub fn get_hash(&self) -> [u8; 32] {
        self.hash
    }

    pub fn hash_as_string(&self) -> String {
        let mut return_str = String::new();
        return_str.push(self.hash[0] as char);

        return_str
    }
}
