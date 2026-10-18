use serde::{Deserialize, Serialize};

use crate::chain::block::{Block, BlockHeader};
use crate::chain::transaction::{Transaction, TransactionHeader};
use crate::chain::utxo::PublicKey;
use crate::node::ConnectedNodeInfo;

#[derive(Serialize, Deserialize)]
pub enum GetDataMessage {
    Block(BlockHeader),
    Transaction(TransactionHeader),
}

#[derive(Serialize, Deserialize)]
pub enum Message {
    CheckBlock(BlockHeader),
    Block(Block),
    Transaction(Transaction),
    NewNode(ConnectedNodeInfo),
    #[allow(dead_code)]
    KeyRefresh,
    CheckTransaction(TransactionHeader),
    GetData(GetDataMessage),
    /// Asks for every block of the node's chain, answered with a `Vec<Block>`. Used to resolve
    /// chain conflicts.
    GetChain,
    /// Answered with 200, used to know if a node is alive
    Ping,
    /// Asks for the unspent outputs of a key, answered with a `Vec<UTXO>`
    GetUtxos(PublicKey),
}
