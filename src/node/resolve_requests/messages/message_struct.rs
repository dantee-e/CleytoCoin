use serde::{Deserialize, Serialize};

use crate::chain::block::{Block, BlockHeader};
use crate::chain::transaction::{Transaction, TransactionHeader};
use crate::chain::utxo::PublicKey;
use crate::node::dtss::SignedDtssMessage;
use crate::node::ConnectedNodeInfo;
use crate::offline::authorization::{DepositAuthorization, NetworkKeyRecord};
use crate::offline::resync::ResyncRecord;

#[derive(Clone, Serialize, Deserialize)]
pub enum GetDataMessage {
    Block(BlockHeader),
    Transaction(TransactionHeader),
}

#[derive(Clone, Serialize, Deserialize)]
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
    /// DKG of the CAR and threshold signatures between the nodes holding it
    Dtss(SignedDtssMessage),
    /// A CVR whose DKG finished, to be mined
    NetworkKey(NetworkKeyRecord),
    /// σ_rede(txd) of a deposit, to be mined
    DepositAuthorization(DepositAuthorization),
    /// An offline wallet submitting its local chain, to be mined
    Resync(ResyncRecord),
    /// Asks for the authorization of the deposit with this txid, answered with a
    /// `DepositAuthorization` (404 while there is none)
    GetDepositAuthorization([u8; 32]),
    /// Asks for every CVR, answered with a `Vec<NetworkKeyRecord>`
    GetNetworkKeys,
}
