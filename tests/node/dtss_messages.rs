//! Characterization tests of the DTSS message plane (`src/node/dtss.rs`).
//!
//! These tests pin down how the nodes exchange DTSS messages *today*, before
//! `src/node/dtss.rs` is rewritten for readability: the DKG of the CAR between
//! eligible nodes, the replay of the messages of an unfinished DKG, the
//! authorization of a deposit by a threshold signature, and the cases the
//! nodes refuse. They are the safety net of the rewrite (AI_REWRITE_INSTRUCTIONS.md
//! §3.2): they must keep passing, with the same assertions, while the file is
//! restructured.
//!
//! The nodes run as real servers on loopback ports, so every DTSS message flows
//! through the same HTTP message plane the production network uses. The test
//! drives the chain — it mines every block itself, with the difficulty of
//! `TEST_DIFFICULTY` — and watches the states of the nodes.

use std::collections::{BTreeMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use cleyto_coin::chain::block::Block;
use cleyto_coin::chain::testing::{mine_next, TEST_DIFFICULTY};
use cleyto_coin::chain::utils::car_threshold;
use cleyto_coin::chain::utxo::{OutPoint, PublicKey, TransactionOutput, UTXO};
use cleyto_coin::chain::wallet::{Wallet, WalletPK};
use cleyto_coin::chain::Chain;
use cleyto_coin::dtss::{
    signing_package, testing::run_dkg_with, verifying_key_bytes, DkgSession,
};
use cleyto_coin::node::dtss::{DtssPayload, SignedDtssMessage};
use cleyto_coin::node::identity::NodeIdentity;
use cleyto_coin::node::{Message, NodeState, RunOptions};
use cleyto_coin::offline::authorization::{
    DepositAuthorization, NetworkKeyRecord,
};
use cleyto_coin::offline::resync::OfflineBlockData;
use cleyto_coin::offline::wallet::OfflineWallet;
use cleyto_coin::{kill_node, run_server_thread_with_options};
use serial_test::serial;

use crate::mock_stream::request_with_response;

/// Polls `condition` until it is true, panicking with `what` after `timeout`
fn wait_for(what: &str, timeout: Duration, condition: impl Fn() -> bool) {
    let deadline = Instant::now() + timeout;
    while !condition() {
        if Instant::now() > deadline {
            panic!("Timed out waiting for: {what}");
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// A node of the test: a real server on a loopback port, killed when dropped,
/// so a failing assertion doesn't leave it holding the port
struct TestNode {
    name: String,
    port: u16,
    state: Arc<Mutex<NodeState>>,
    key_file: PathBuf,
}

impl Drop for TestNode {
    fn drop(&mut self) {
        let _ = kill_node(self.name.clone());
        let _ = std::fs::remove_file(&self.key_file);
    }
}

/// Starts a node identified by `key`, running with `chain` and not mining
fn start_node(name: &str, port: u16, chain: Chain, key: &WalletPK) -> TestNode {
    let key_file =
        std::env::temp_dir().join(format!("cleyto_dtss_test_{name}.pem"));
    std::fs::write(&key_file, key.to_pem()).unwrap();

    let options = RunOptions {
        port,
        mine: false,
        discovery: None,
        key_file: Some(key_file.clone()),
        ..RunOptions::default()
    };
    let (_, state) =
        run_server_thread_with_options(name.to_string(), chain, options);
    TestNode {
        name: name.to_string(),
        port,
        state,
        key_file,
    }
}

/// POSTs `message` to the node's `/messages` endpoint, returning the status
fn post_message(node: &TestNode, message: &Message) -> reqwest::StatusCode {
    reqwest::blocking::Client::new()
        .post(format!("http://127.0.0.1:{}/messages", node.port))
        .body(serde_json::to_string(message).unwrap())
        .send()
        .unwrap()
        .status()
}

/// Like `post_message`, but the message must be accepted
fn deliver(node: &TestNode, message: &Message) {
    let status = post_message(node, message);
    assert_eq!(status, 200, "the node refused the message");
}

/// Tells every node about every other node, so they all compute the same
/// eligible set (learning a node doesn't sync the chain, which these tests
/// control block by block)
fn connect_all(nodes: &[TestNode]) {
    let infos: Vec<_> = nodes
        .iter()
        .map(|node| {
            node.state
                .lock()
                .unwrap()
                .self_info()
                .expect("the node is running, so it knows its own address")
        })
        .collect();
    for node in nodes {
        for info in &infos {
            deliver(node, &Message::NewNode(info.clone()));
        }
    }
}

/// Mines the next empty block of `chain` with the reward for `miner` and
/// adds it to `chain`
fn mine_block(chain: &mut Chain, miner: &PublicKey) -> Block {
    let block = mine_next(chain, &[], miner);
    chain.try_add_block(block.clone()).unwrap();
    block
}

/// Mines the next block of `chain` with `offline` data in it and adds it to
/// `chain`
fn mine_offline_block(
    chain: &mut Chain,
    miner: &PublicKey,
    offline: OfflineBlockData,
) -> Block {
    let mut candidate = Block::candidate(chain, &[], miner);
    candidate.set_offline_data(offline);
    let block = candidate.mine_block(chain.difficulty);
    chain.try_add_block(block.clone()).unwrap();
    block
}

/// Mines the next block of `chain` and hands it to `node`, which relays it to
/// the others
fn mine_and_post(
    chain: &mut Chain,
    node: &TestNode,
    miner: &PublicKey,
) -> Block {
    let block = mine_block(chain, miner);
    deliver(node, &Message::Block(block.clone()));
    block
}

/// Mines the next block of `chain` with `offline` data in it and hands it to
/// `node`, which relays it to the others
fn mine_offline_and_post(
    chain: &mut Chain,
    node: &TestNode,
    miner: &PublicKey,
    offline: OfflineBlockData,
) -> Block {
    let block = mine_offline_block(chain, miner, offline);
    deliver(node, &Message::Block(block.clone()));
    block
}

/// The CVRs the node is waiting to mine
fn pending_network_keys(node: &TestNode) -> Vec<NetworkKeyRecord> {
    node.state
        .lock()
        .unwrap()
        .pending_offline()
        .network_keys
        .clone()
}

/// A chain that gives 1000 to `user`, where every key of `miners` mined one
/// block (the minimum to be eligible for the CAR)
fn chain_where_everyone_mined(miners: &[PublicKey], user: &Wallet) -> Chain {
    let mut chain = Chain::with_difficulty(
        vec![TransactionOutput::new(1000, user)],
        TEST_DIFFICULTY,
    );
    for miner in miners {
        mine_block(&mut chain, miner);
    }
    chain
}

#[test]
#[serial(node_port)]
fn three_eligible_nodes_run_the_dkg_and_hold_the_same_cvr() {
    let keys: Vec<(Wallet, WalletPK)> = (0..3).map(|_| Wallet::new()).collect();
    let node_keys: Vec<PublicKey> = keys
        .iter()
        .map(|(wallet, _)| wallet.to_public_key())
        .collect();
    let user = Wallet::new();
    let mut chain = chain_where_everyone_mined(&node_keys, &user.0);

    let nodes = vec![
        start_node("dtss_happy_a", 9710, chain.clone(), &keys[0].1),
        start_node("dtss_happy_b", 9711, chain.clone(), &keys[1].1),
        start_node("dtss_happy_c", 9712, chain.clone(), &keys[2].1),
    ];
    connect_all(&nodes);

    // A new block makes every eligible node start its part of the DKG
    mine_and_post(&mut chain, &nodes[0], &node_keys[0]);

    wait_for(
        "the DKG to finish on every node",
        Duration::from_secs(60),
        || {
            nodes
                .iter()
                .all(|node| pending_network_keys(node).len() == 1)
        },
    );

    // All three ended up with the same CVR: epoch 0, every participant, the
    // threshold of the proposal
    let records: Vec<NetworkKeyRecord> = nodes
        .iter()
        .map(|node| {
            let mut records = pending_network_keys(node);
            assert_eq!(records.len(), 1);
            records.pop().unwrap()
        })
        .collect();
    let record = &records[0];
    let mut participants = node_keys.clone();
    participants.sort();
    assert_eq!(record.epoch, 0);
    assert_eq!(record.participants, participants);
    assert_eq!(record.threshold, car_threshold(participants.len()));
    assert!(
        records.iter().all(|other| other == record),
        "the nodes hold different CVRs"
    );

    // Once the CVR is mined, every node holds a share of the CAR
    mine_offline_and_post(
        &mut chain,
        &nodes[0],
        &node_keys[1],
        OfflineBlockData {
            network_keys: vec![record.clone()],
            ..OfflineBlockData::default()
        },
    );
    wait_for(
        "the CVR to be on every chain",
        Duration::from_secs(60),
        || {
            nodes
                .iter()
                .all(|node| node.state.lock().unwrap().holds_car_share())
        },
    );
}

/// The chain of the late-joiner test: A, B and C each mined a block and
/// published the CVR of the first epoch between them, then D mined a block too,
/// which makes all four eligible for the next epoch. Returns the full chain and
/// the same chain without D's block, which is what the late node starts with.
fn chain_with_a_published_cvr_and_a_late_miner(
    miners: &[PublicKey],
    user: &Wallet,
) -> (Chain, Chain) {
    let mut chain = chain_where_everyone_mined(&miners[..3], user);

    let mut cvr_participants = miners[..3].to_vec();
    cvr_participants.sort();
    let threshold = car_threshold(cvr_participants.len());
    let shares = run_dkg_with(&cvr_participants, threshold, 0);
    mine_offline_block(
        &mut chain,
        &miners[0],
        OfflineBlockData {
            network_keys: vec![NetworkKeyRecord {
                epoch: 0,
                verifying_key: verifying_key_bytes(&shares[0].2),
                participants: cvr_participants,
                threshold,
            }],
            ..OfflineBlockData::default()
        },
    );

    let chain_of_the_late_node = chain.clone();
    mine_block(&mut chain, &miners[3]);
    (chain, chain_of_the_late_node)
}

#[test]
#[serial(node_port)]
fn a_node_that_missed_the_dkg_messages_completes_it_with_the_replayed_ones() {
    let keys: Vec<(Wallet, WalletPK)> = (0..4).map(|_| Wallet::new()).collect();
    let node_keys: Vec<PublicKey> = keys
        .iter()
        .map(|(wallet, _)| wallet.to_public_key())
        .collect();
    let user = Wallet::new();
    let (mut chain, chain_of_the_late_node) =
        chain_with_a_published_cvr_and_a_late_miner(&node_keys, &user.0);

    let nodes = vec![
        start_node("dtss_late_a", 9713, chain.clone(), &keys[0].1),
        start_node("dtss_late_b", 9714, chain.clone(), &keys[1].1),
        start_node("dtss_late_c", 9715, chain.clone(), &keys[2].1),
        // One block behind: on its own chain D hasn't mined anything, so it
        // refuses the DKG invitations of the second epoch
        start_node("dtss_late_d", 9716, chain_of_the_late_node, &keys[3].1),
    ];
    connect_all(&nodes);

    // The DKG of the second epoch starts between all four, invited by B (the
    // same message a node sends when it starts its own part)
    let mut participants = node_keys.clone();
    participants.sort();
    let threshold = car_threshold(participants.len());
    let (_, package) =
        DkgSession::start(1, &node_keys[1], &participants, threshold).unwrap();
    // B's key again, loaded from the PEM, since a WalletPK can't be cloned
    let key_of_b =
        openssl::pkey::PKey::private_key_from_pem(&keys[1].1.to_pem()).unwrap();
    let invitation = SignedDtssMessage::new(
        &NodeIdentity::from_key(key_of_b.into()),
        DtssPayload::DkgRound1 {
            epoch: 1,
            participants: participants.clone(),
            threshold,
            package,
        },
    );
    deliver(&nodes[0], &Message::Dtss(invitation));

    // A, B and C start their parts, but the late node refuses every message
    // and the DKG can't finish without it
    std::thread::sleep(Duration::from_millis(1500));
    assert!(
        nodes
            .iter()
            .all(|node| pending_network_keys(node).is_empty()),
        "the DKG finished without the late node"
    );

    // A new block reaches the late node, which syncs the chain. The messages
    // replayed after this chain update may still arrive while it syncs, and
    // be refused again
    mine_and_post(&mut chain, &nodes[0], &node_keys[0]);
    wait_for(
        "the late node to sync the chain",
        Duration::from_secs(30),
        || {
            nodes[3].state.lock().unwrap().chain().blocks.len()
                == chain.blocks.len()
        },
    );

    // One more block: the nodes replay the messages of the unfinished DKG
    // after every chain update, and the late node accepts them now that it is
    // caught up, joins the DKG, and the DKG completes with all four
    mine_and_post(&mut chain, &nodes[0], &node_keys[1]);

    wait_for(
        "the DKG to finish with the late node",
        Duration::from_secs(60),
        || {
            nodes
                .iter()
                .all(|node| pending_network_keys(node).len() == 1)
        },
    );

    let records: Vec<NetworkKeyRecord> = nodes
        .iter()
        .map(|node| {
            let records = pending_network_keys(node);
            assert_eq!(
                records.len(),
                1,
                "a node is waiting to mine {records:?}"
            );
            records[0].clone()
        })
        .collect();
    let record = &records[0];
    assert_eq!(record.epoch, 1);
    assert_eq!(record.participants, participants);
    assert_eq!(record.threshold, car_threshold(participants.len()));
    assert!(
        records.iter().all(|other| other == record),
        "the nodes hold different CVRs"
    );
}

/// Runs the DKG between the nodes and mines its CVR, leaving every node holding
/// a share of the CAR. Returns the published record. The chain must make every
/// node eligible and the nodes must be connected.
fn establish_the_car(
    chain: &mut Chain,
    nodes: &[TestNode],
    node_keys: &[PublicKey],
) -> NetworkKeyRecord {
    mine_and_post(chain, &nodes[0], &node_keys[0]);
    wait_for(
        "the DKG to finish on every node",
        Duration::from_secs(60),
        || {
            nodes
                .iter()
                .all(|node| pending_network_keys(node).len() == 1)
        },
    );
    let mut record = pending_network_keys(&nodes[0]);
    let record = record.pop().unwrap();

    mine_offline_and_post(
        chain,
        &nodes[0],
        &node_keys[1],
        OfflineBlockData {
            network_keys: vec![record.clone()],
            ..OfflineBlockData::default()
        },
    );
    wait_for(
        "the CVR to be on every chain",
        Duration::from_secs(60),
        || {
            nodes
                .iter()
                .all(|node| node.state.lock().unwrap().holds_car_share())
        },
    );
    record
}

/// The CVRs and authorizations the node is waiting to mine
fn pending_offline_data(node: &TestNode) -> OfflineBlockData {
    node.state.lock().unwrap().pending_offline().clone()
}

#[test]
#[serial(node_port)]
fn the_network_authorizes_a_confirmed_deposit_with_a_threshold_signature() {
    let keys: Vec<(Wallet, WalletPK)> = (0..3).map(|_| Wallet::new()).collect();
    let node_keys: Vec<PublicKey> = keys
        .iter()
        .map(|(wallet, _)| wallet.to_public_key())
        .collect();
    let user = Wallet::new();
    let mut chain = chain_where_everyone_mined(&node_keys, &user.0);

    let nodes = vec![
        start_node("dtss_deposit_a", 9717, chain.clone(), &keys[0].1),
        start_node("dtss_deposit_b", 9718, chain.clone(), &keys[1].1),
        start_node("dtss_deposit_c", 9719, chain.clone(), &keys[2].1),
    ];
    connect_all(&nodes);
    let cvr = establish_the_car(&mut chain, &nodes, &node_keys);

    // The user deposits 600 to their offline wallet
    let offline_wallet = OfflineWallet::new();
    let coins = chain.utxos_owned_by(&user.0.to_public_key());
    let deposit = offline_wallet
        .deposit_transaction(&user.1, &coins, 600)
        .unwrap();
    let deposit_txid = deposit.txid();
    let deposited_coin = deposit.deposited_utxo().unwrap();
    let deposit_block =
        mine_next(&chain, std::slice::from_ref(&deposit), &node_keys[2]);
    chain.try_add_block(deposit_block.clone()).unwrap();
    deliver(&nodes[0], &Message::Block(deposit_block));

    // Not before the deposit has enough confirmations
    std::thread::sleep(Duration::from_secs(1));
    assert!(
        nodes.iter().all(|node| {
            pending_offline_data(node).authorizations.is_empty()
        }),
        "the deposit was authorized without enough confirmations"
    );

    // The confirmations arrive; the coordinator of the turn gathers the
    // commitments and the signature shares of the other holders of the CAR and
    // publishes σ_rede(txd)
    mine_and_post(&mut chain, &nodes[0], &node_keys[0]);

    wait_for(
        "the deposit to be authorized everywhere",
        Duration::from_secs(60),
        || {
            nodes.iter().all(|node| {
                pending_offline_data(node)
                    .authorizations
                    .iter()
                    .any(|a| a.deposit_txid == deposit_txid)
            })
        },
    );

    // Every node is waiting to mine the same valid authorization: signed by
    // the CAR, for this deposit, to this offline wallet
    let authorizations: Vec<DepositAuthorization> = nodes
        .iter()
        .map(|node| {
            let authorization = pending_offline_data(node)
                .authorizations
                .into_iter()
                .find(|a| a.deposit_txid == deposit_txid)
                .unwrap();
            assert!(authorization.verify(&[cvr.clone()]));
            assert_eq!(authorization.ovk, offline_wallet.ovk());
            assert_eq!(authorization.coin, deposited_coin);
            assert_eq!(authorization.epoch, cvr.epoch);
            authorization
        })
        .collect();
    assert!(
        authorizations.windows(2).all(|pair| pair[0] == pair[1]),
        "the nodes are waiting to mine different authorizations"
    );

    // The coins stay frozen until the wallet resynchronizes
    assert!(nodes.iter().all(|node| {
        node.state
            .lock()
            .unwrap()
            .chain()
            .offline
            .frozen
            .contains_key(&deposited_coin.outpoint)
    }));

    // Once the authorization is mined, a new sign request for the same deposit
    // is refused
    mine_offline_and_post(
        &mut chain,
        &nodes[0],
        &node_keys[1],
        OfflineBlockData {
            authorizations: vec![authorizations[0].clone()],
            ..OfflineBlockData::default()
        },
    );
    wait_for(
        "the authorization to be on every chain",
        Duration::from_secs(30),
        || {
            nodes.iter().all(|node| {
                node.state
                    .lock()
                    .unwrap()
                    .chain()
                    .offline
                    .authorizations
                    .contains_key(&deposit_txid)
            })
        },
    );

    let request = SignedDtssMessage::new(
        &NodeIdentity::generate(),
        DtssPayload::SignCommit {
            authorization: DepositAuthorization::unsigned(
                deposit_txid,
                offline_wallet.ovk(),
                deposited_coin,
                cvr.epoch,
            ),
        },
    );
    assert_eq!(
        post_message(&nodes[0], &Message::Dtss(request)),
        400,
        "a sign request for an already authorized deposit was accepted"
    );
}

// --- What the nodes refuse ----------------------------------------------

/// A node with no peers, running with a chain where its own key and the keys
/// of `identities` each mined a block, so all of them are eligible. The node
/// holds no part of the CAR (it never ran a DKG); `identities` can sign DTSS
/// messages as the other participants
fn isolated_node_state() -> (Arc<Mutex<NodeState>>, Vec<NodeIdentity>) {
    let identities: Vec<NodeIdentity> = (0..3)
        .map(|_| NodeIdentity::from_key(Wallet::new().1))
        .collect();
    let mut miners: Vec<PublicKey> = identities
        .iter()
        .map(|identity| identity.public_key())
        .collect();
    let node_identity = NodeIdentity::from_key(Wallet::new().1);
    miners.push(node_identity.public_key());
    let chain = chain_where_everyone_mined(&miners, &Wallet::new().0);

    let mut state = NodeState::new(true, chain, Vec::new(), HashSet::new());
    state.set_identity(node_identity);
    (Arc::new(Mutex::new(state)), identities)
}

/// POSTs the message to the state's /messages endpoint as if it had arrived
/// over the network, returning the status the node answers with
fn post_to_state(message: &Message, state: &Arc<Mutex<NodeState>>) -> u16 {
    let body = serde_json::to_string(message).unwrap();
    request_with_response("POST", "/messages", Some(&body), state.clone())
        .status()
}

/// An invitation to the DKG of `epoch` between `participants`, signed by
/// `from`. A refused invitation is checked before its package is ever read,
/// so the refusal tests can pass an empty one
fn dkg_invitation(
    from: &NodeIdentity,
    epoch: u64,
    participants: Vec<PublicKey>,
    threshold: u16,
    package: Vec<u8>,
) -> SignedDtssMessage {
    SignedDtssMessage::new(
        from,
        DtssPayload::DkgRound1 {
            epoch,
            participants,
            threshold,
            package,
        },
    )
}

/// The sorted participants of an invitation everyone is eligible for: the
/// signing identities and the node itself
fn eligible_participants(
    state: &Arc<Mutex<NodeState>>,
    identities: &[NodeIdentity],
) -> Vec<PublicKey> {
    let mut participants: Vec<PublicKey> = identities
        .iter()
        .map(|identity| identity.public_key())
        .collect();
    participants.push(state.lock().unwrap().identity().public_key());
    participants.sort();
    participants
}

#[test]
fn a_valid_dkg_invitation_is_accepted() {
    let (state, identities) = isolated_node_state();
    let participants = eligible_participants(&state, &identities);
    let (_, package) = DkgSession::start(
        0,
        &identities[0].public_key(),
        &participants,
        car_threshold(participants.len()),
    )
    .unwrap();
    let invitation = dkg_invitation(
        &identities[0],
        0,
        participants.clone(),
        car_threshold(participants.len()),
        package,
    );
    assert_eq!(post_to_state(&Message::Dtss(invitation), &state), 200);
}

#[test]
fn a_dtss_message_with_an_invalid_signature_is_refused() {
    let (state, identities) = isolated_node_state();
    let participants = eligible_participants(&state, &identities);
    let mut invitation = dkg_invitation(
        &identities[0],
        0,
        participants.clone(),
        car_threshold(participants.len()),
        Vec::new(),
    );
    // The signature was made for another message
    invitation.signature[0] ^= 1;
    assert_eq!(post_to_state(&Message::Dtss(invitation), &state), 400);
}

#[test]
fn a_dkg_invitation_of_a_wrong_epoch_is_refused() {
    let (state, identities) = isolated_node_state();
    let participants = eligible_participants(&state, &identities);
    // The chain has no CVR, so the current epoch is 0
    let invitation = dkg_invitation(
        &identities[0],
        1,
        participants.clone(),
        car_threshold(participants.len()),
        Vec::new(),
    );
    assert_eq!(post_to_state(&Message::Dtss(invitation), &state), 400);
}

#[test]
fn a_dkg_invitation_with_an_ineligible_participant_is_refused() {
    let (state, identities) = isolated_node_state();
    // A key that never mined a block of the chain
    let stranger = NodeIdentity::from_key(Wallet::new().1);
    let mut participants =
        vec![identities[0].public_key(), stranger.public_key()];
    participants.push(state.lock().unwrap().identity().public_key());
    participants.sort();
    let invitation = dkg_invitation(
        &identities[0],
        0,
        participants.clone(),
        car_threshold(participants.len()),
        Vec::new(),
    );
    assert_eq!(post_to_state(&Message::Dtss(invitation), &state), 400);
}

#[test]
fn a_dkg_invitation_that_leaves_out_the_receiver_is_refused() {
    let (state, identities) = isolated_node_state();
    // Only the three identities: the node itself is left out
    let mut participants: Vec<PublicKey> = identities
        .iter()
        .map(|identity| identity.public_key())
        .collect();
    participants.sort();
    let invitation = dkg_invitation(
        &identities[0],
        0,
        participants.clone(),
        car_threshold(participants.len()),
        Vec::new(),
    );
    assert_eq!(post_to_state(&Message::Dtss(invitation), &state), 400);
}

#[test]
fn a_dkg_invitation_from_an_outsider_is_refused() {
    let (state, identities) = isolated_node_state();
    let participants = eligible_participants(&state, &identities);
    // The sender is nobody of the DKG
    let outsider = NodeIdentity::from_key(Wallet::new().1);
    let invitation = dkg_invitation(
        &outsider,
        0,
        participants.clone(),
        car_threshold(participants.len()),
        Vec::new(),
    );
    assert_eq!(post_to_state(&Message::Dtss(invitation), &state), 400);
}

#[test]
fn a_dkg_invitation_with_the_wrong_threshold_is_refused() {
    let (state, identities) = isolated_node_state();
    let participants = eligible_participants(&state, &identities);
    let invitation =
        dkg_invitation(&identities[0], 0, participants.clone(), 2, Vec::new());
    assert_eq!(post_to_state(&Message::Dtss(invitation), &state), 400);
}

#[test]
fn a_dkg_invitation_with_unsorted_participants_is_refused() {
    let (state, identities) = isolated_node_state();
    let mut participants = eligible_participants(&state, &identities);
    participants.reverse();
    let invitation = dkg_invitation(
        &identities[0],
        0,
        participants.clone(),
        car_threshold(participants.len()),
        Vec::new(),
    );
    assert_eq!(post_to_state(&Message::Dtss(invitation), &state), 400);
}

#[test]
fn a_round2_package_of_an_unknown_dkg_is_refused() {
    let (state, identities) = isolated_node_state();
    let participants = eligible_participants(&state, &identities);
    let receiver = state.lock().unwrap().identity().public_key();
    let message = SignedDtssMessage::new(
        &identities[0],
        DtssPayload::DkgRound2 {
            epoch: 0,
            participants: participants.clone(),
            encrypted_package: receiver.encrypt(b"a package").unwrap(),
        },
    );
    assert_eq!(post_to_state(&Message::Dtss(message), &state), 400);
}

#[test]
fn a_sign_request_of_an_unknown_deposit_is_refused() {
    let (state, identities) = isolated_node_state();
    let txid = [7; 32];
    let coin = UTXO::new(
        OutPoint { txid, vout: 0 },
        TransactionOutput::new(600, identities[0].public_key()),
    );
    let request = SignedDtssMessage::new(
        &identities[0],
        DtssPayload::SignCommit {
            authorization: DepositAuthorization::unsigned(
                txid,
                identities[0].public_key(),
                coin,
                0,
            ),
        },
    );
    assert_eq!(post_to_state(&Message::Dtss(request), &state), 400);
}

/// POSTs the message and returns the status with the body of the answer
fn post_message_for_answer(
    node: &TestNode,
    message: &Message,
) -> (reqwest::StatusCode, String) {
    let response = reqwest::blocking::Client::new()
        .post(format!("http://127.0.0.1:{}/messages", node.port))
        .body(serde_json::to_string(message).unwrap())
        .send()
        .unwrap();
    (response.status(), response.text().unwrap())
}

#[test]
#[serial(node_port)]
fn a_signer_refuses_share_requests_with_another_message_or_no_commitments() {
    let keys: Vec<(Wallet, WalletPK)> = (0..3).map(|_| Wallet::new()).collect();
    let node_keys: Vec<PublicKey> = keys
        .iter()
        .map(|(wallet, _)| wallet.to_public_key())
        .collect();
    let user = Wallet::new();
    let mut chain = chain_where_everyone_mined(&node_keys, &user.0);

    let nodes = vec![
        start_node("dtss_sign_a", 9720, chain.clone(), &keys[0].1),
        start_node("dtss_sign_b", 9721, chain.clone(), &keys[1].1),
        start_node("dtss_sign_x", 9722, chain.clone(), &keys[2].1),
    ];
    connect_all(&nodes);
    let cvr = establish_the_car(&mut chain, &nodes, &node_keys);

    // The user deposits, and the third holder of the CAR goes offline before
    // the confirmations: without it, no coordinator can gather the threshold
    // of commitments, so the deposit stays unauthorized
    let offline_wallet = OfflineWallet::new();
    let coins = chain.utxos_owned_by(&user.0.to_public_key());
    let deposit = offline_wallet
        .deposit_transaction(&user.1, &coins, 600)
        .unwrap();
    let deposited_coin = deposit.deposited_utxo().unwrap();
    let deposit_block =
        mine_next(&chain, std::slice::from_ref(&deposit), &node_keys[2]);
    chain.try_add_block(deposit_block.clone()).unwrap();
    deliver(&nodes[0], &Message::Block(deposit_block));

    kill_node(nodes[2].name.clone()).unwrap();
    std::thread::sleep(Duration::from_millis(300));

    mine_and_post(&mut chain, &nodes[0], &node_keys[0]);
    std::thread::sleep(Duration::from_secs(2));
    assert!(
        nodes[..2].iter().all(|node| {
            pending_offline_data(node).authorizations.is_empty()
        }),
        "the deposit was authorized without the whole threshold"
    );

    // A holder of the CAR answers a sign request with its commitments...
    let authorization = DepositAuthorization::unsigned(
        deposit.txid(),
        deposited_coin.output.owner.clone(),
        deposited_coin.clone(),
        cvr.epoch,
    );
    let requester = NodeIdentity::generate();
    let request = SignedDtssMessage::new(
        &requester,
        DtssPayload::SignCommit {
            authorization: authorization.clone(),
        },
    );
    let (status, body) =
        post_message_for_answer(&nodes[0], &Message::Dtss(request));
    assert_eq!(status, 200);
    let commitments: Vec<u8> = serde_json::from_str(&body).unwrap();
    let signer = BTreeMap::from([(requester.public_key(), commitments)]);
    let package = signing_package(&signer, &authorization.message()).unwrap();

    // ...but it refuses to sign a message other than the one it agreed to...
    let another_message = signing_package(&signer, b"another message").unwrap();
    let request = SignedDtssMessage::new(
        &requester,
        DtssPayload::SignShare {
            authorization: authorization.clone(),
            signing_package: another_message,
        },
    );
    assert_eq!(
        post_message(&nodes[0], &Message::Dtss(request)),
        400,
        "a signer signed a message other than the authorization's"
    );

    // ...and it refuses a share request that had no commitments first
    let request = SignedDtssMessage::new(
        &NodeIdentity::generate(),
        DtssPayload::SignShare {
            authorization: authorization.clone(),
            signing_package: package,
        },
    );
    assert_eq!(
        post_message(&nodes[0], &Message::Dtss(request)),
        400,
        "a signer answered a share request out of nowhere"
    );

    // Nothing of this authorized the deposit
    assert!(nodes[..2]
        .iter()
        .all(|node| { pending_offline_data(node).authorizations.is_empty() }));
}
