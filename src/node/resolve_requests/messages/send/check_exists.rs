use std::collections::HashSet;

use futures::future::join_all;

use crate::{
    chain::{block::Block, transaction::Transaction},
    error_handling::CleytoResult,
    node::{
        resolve_requests::messages::{GetDataMessage, Message},
        ConnectedNodeInfo,
    },
};

use super::send_message_to_connected_node;

/// Sends the message to every connected node at the same time, skipping the
/// one that sent it to us. Returns each node's answer.
pub(crate) fn send_message(
    message: &Message,
    connected_nodes: &HashSet<ConnectedNodeInfo>,
    source: Option<&[u8]>,
) -> Vec<(ConnectedNodeInfo, CleytoResult<String>)> {
    let source_pkey = source.unwrap_or_default();

    let sends = connected_nodes
        .iter()
        .filter(|node| node.public_key != source_pkey)
        .map(|node| async move {
            (
                node.clone(),
                send_message_to_connected_node(node, message).await,
            )
        });

    // The callers run in the node's thread pool, outside of any async runtime
    async_std::task::block_on(join_all(sends))
}

/// Nodes whose answer to a notification was a `GetData` passing `wanted`, i.e. those that
/// don't have the data yet and asked for it
fn nodes_asking_for(
    answers: Vec<(ConnectedNodeInfo, CleytoResult<String>)>,
    wanted: impl Fn(&GetDataMessage) -> bool,
) -> HashSet<ConnectedNodeInfo> {
    answers
        .into_iter()
        .filter_map(|(node, answer)| {
            let message: Message = serde_json::from_str(&answer.ok()?).ok()?;
            match message {
                Message::GetData(get_data) if wanted(&get_data) => Some(node),
                _ => None,
            }
        })
        .collect()
}

/// Sends the transaction's header to the connected nodes, and the whole transaction to those
/// who answer asking for it. source is public key of message sender
pub fn notify_new_transaction(
    transaction: &Transaction,
    connected_nodes: &HashSet<ConnectedNodeInfo>,
    source: Option<&[u8]>,
) -> Vec<CleytoResult<()>> {
    let header = transaction.to_header();
    let answers = send_message(
        &Message::CheckTransaction(header.clone()),
        connected_nodes,
        source,
    );

    let asking = nodes_asking_for(
        answers,
        |get_data| matches!(get_data, GetDataMessage::Transaction(h) if *h == header),
    );
    send_message(&Message::Transaction(transaction.clone()), &asking, None)
        .into_iter()
        .map(|(_, result)| result.map(|_| ()))
        .collect()
}

/// Sends the block's header to the connected nodes, and the whole block to those who answer
/// asking for it. source is public key of message sender
pub fn notify_new_block(
    block: &Block,
    connected_nodes: &HashSet<ConnectedNodeInfo>,
    source: Option<&[u8]>,
) -> Vec<CleytoResult<()>> {
    let header = block.to_header();
    let answers = send_message(
        &Message::CheckBlock(header.clone()),
        connected_nodes,
        source,
    );

    let asking = nodes_asking_for(
        answers,
        |get_data| matches!(get_data, GetDataMessage::Block(h) if *h == header),
    );
    send_message(&Message::Block(block.clone()), &asking, None)
        .into_iter()
        .map(|(_, result)| result.map(|_| ()))
        .collect()
}

pub fn notify_new_node(
    node: &ConnectedNodeInfo,
    connected_nodes: &HashSet<ConnectedNodeInfo>,
    source: Option<&[u8]>,
) -> Vec<CleytoResult<()>> {
    let message = Message::NewNode(node.clone());

    send_message(&message, connected_nodes, source)
        .into_iter()
        .map(|(_, result)| result.map(|_| ()))
        .collect()
}
