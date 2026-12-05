//! The node's side of the DTSS and of the offline payments: running the DKG of the CAR with
//! the other eligible nodes, coordinating the threshold signatures that authorize deposits,
//! and keeping the offline data (CVRs, authorizations, resynchronizations) waiting to be mined.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, Mutex};

use frost_ed25519::keys::{KeyPackage, PublicKeyPackage};
use frost_ed25519::round1::SigningNonces;
use openssl::sha::sha256;
use serde::{Deserialize, Serialize};

use crate::chain::block::Block;
use crate::chain::utils::{
    car_threshold, MIN_BLOCKS_TO_BE_ELIGIBLE, MIN_NODES_FOR_CAR,
};
use crate::chain::utxo::PublicKey;
use crate::dtss::{self, DkgSession};
use crate::error_handling::{CleytoResult, CleytonError};
use crate::node::identity::NodeIdentity;
use crate::node::resolve_requests::messages::send::{
    send_message, send_message_to_connected_node,
};
use crate::node::{ConnectedNodeInfo, Message, NodeState};
use crate::offline::authorization::{DepositAuthorization, NetworkKeyRecord};
use crate::offline::resync::ResyncRecord;
use crate::offline::state::{OfflineBlockData, OfflineState};
use crate::offline::Txid;

/// The coordinator of a deposit's authorization changes every this many blocks, so a
/// coordinator that is offline doesn't block the deposit forever
pub const COORDINATOR_TURN_BLOCKS: u64 = 3;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum DtssPayload {
    DkgRound1 {
        epoch: u64,
        participants: Vec<PublicKey>,
        threshold: u16,
        package: Vec<u8>,
    },
    /// The package is encrypted with the recipient's key: only it may learn its share
    DkgRound2 {
        epoch: u64,
        participants: Vec<PublicKey>,
        encrypted_package: Vec<u8>,
    },
    /// Round 1 of a threshold signature, answered with the signer's commitments
    SignCommit { authorization: DepositAuthorization },
    /// Round 2, answered with the signer's signature share
    SignShare {
        authorization: DepositAuthorization,
        signing_package: Vec<u8>,
    },
}

/// DTSS messages are signed by the sending node: FROST requires knowing who sent each package
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SignedDtssMessage {
    pub from: PublicKey,
    pub payload: DtssPayload,
    pub signature: Vec<u8>,
}

impl SignedDtssMessage {
    fn bytes(payload: &DtssPayload) -> Vec<u8> {
        serde_json::to_vec(payload)
            .expect("DTSS payload serialization can't fail")
    }

    pub fn new(identity: &NodeIdentity, payload: DtssPayload) -> Self {
        Self {
            from: identity.public_key(),
            signature: identity.sign(&Self::bytes(&payload)),
            payload,
        }
    }

    pub fn verify(&self) -> bool {
        self.from
            .verify(&Self::bytes(&self.payload), &self.signature)
            .unwrap_or(false)
    }
}

type SessionKey = (u64, Vec<PublicKey>);

#[derive(Default)]
pub struct DtssState {
    sessions: HashMap<SessionKey, DkgSession>,
    /// Messages this node sent in each DKG that didn't finish. They are sent again after every
    /// chain update, since a participant that was a block behind may have refused them.
    sent: HashMap<SessionKey, Vec<Outgoing>>,
    /// Key shares of finished DKGs, by CVR
    shares: HashMap<Vec<u8>, (KeyPackage, PublicKeyPackage)>,
    /// Nonces of signatures in progress, by authorization and coordinator (two nodes may
    /// coordinate the same authorization at once, each must get shares for its own nonces)
    nonces: HashMap<([u8; 32], PublicKey), SigningNonces>,
    /// Deposits this node is coordinating the authorization of
    authorizing: HashSet<Txid>,
}

impl DtssState {
    pub fn has_share_of(&self, record: &NetworkKeyRecord) -> bool {
        self.shares.contains_key(&record.verifying_key)
    }
}

/// A message to send once the state's lock is released
pub(crate) type Outgoing = (ConnectedNodeInfo, Message);

fn dtss_error(e: impl ToString) -> CleytonError {
    CleytonError::DtssError(e.to_string())
}

fn signing_session(authorization: &DepositAuthorization) -> [u8; 32] {
    sha256(&authorization.message())
}

impl NodeState {
    fn node_info_of(&self, key: &PublicKey) -> Option<ConnectedNodeInfo> {
        self.connected_nodes
            .iter()
            .chain(self.self_info().as_ref())
            .find(|node| node.der_key().is_ok_and(|k| &k == key))
            .cloned()
    }

    /// The DKG must be for the next epoch, between enough nodes that mined blocks of the chain
    fn check_dkg(
        &self,
        epoch: u64,
        participants: &[PublicKey],
        threshold: u16,
        from: &PublicKey,
    ) -> CleytoResult<()> {
        let me = self.identity.public_key();
        let mined = self.chain.blocks_mined_by();
        let mut sorted = participants.to_vec();
        sorted.sort();
        sorted.dedup();
        if sorted != participants
            || participants.len() < MIN_NODES_FOR_CAR
            || threshold != car_threshold(participants.len())
            || epoch != self.chain.offline.network_keys.len() as u64
            || !participants.contains(&me)
            || !participants.contains(from)
            || participants.iter().any(|key| {
                mined.get(key).copied().unwrap_or(0) < MIN_BLOCKS_TO_BE_ELIGIBLE
            })
        {
            return Err(dtss_error("Invalid DKG invitation"));
        }
        Ok(())
    }

    /// Starts this node's part of a DKG if it isn't running yet, returning its round 1
    /// messages
    fn start_dkg(
        &mut self,
        epoch: u64,
        participants: Vec<PublicKey>,
    ) -> CleytoResult<Vec<Outgoing>> {
        let key = (epoch, participants.clone());
        if self.dtss.sessions.contains_key(&key) {
            return Ok(Vec::new());
        }
        let threshold = car_threshold(participants.len());
        let (session, package) = DkgSession::start(
            epoch,
            &self.identity.public_key(),
            &participants,
            threshold,
        )?;
        self.dtss.sessions.insert(key, session);

        let message = Message::Dtss(SignedDtssMessage::new(
            &self.identity,
            DtssPayload::DkgRound1 {
                epoch,
                participants: participants.clone(),
                threshold,
                package,
            },
        ));
        let me = self.identity.public_key();
        let outgoing: Vec<Outgoing> = participants
            .iter()
            .filter(|key| **key != me)
            .filter_map(|key| self.node_info_of(key))
            .map(|node| (node, message.clone()))
            .collect();
        self.dtss
            .sent
            .insert((epoch, participants), outgoing.clone());
        Ok(outgoing)
    }

    fn finish_dkg(&mut self, key: &SessionKey) -> Vec<Outgoing> {
        let Some(session) = self.dtss.sessions.get(key) else {
            return Vec::new();
        };
        let Some((key_package, public)) = session.result().cloned() else {
            return Vec::new();
        };
        let record = NetworkKeyRecord {
            epoch: session.epoch,
            verifying_key: dtss::verifying_key_bytes(&public),
            participants: key.1.clone(),
            threshold: session.threshold,
        };
        self.dtss.sessions.remove(key);
        self.dtss.sent.remove(key);
        self.dtss
            .shares
            .insert(record.verifying_key.clone(), (key_package, public));
        self.add_pending_network_key(record.clone());

        // Every miner must be able to publish it, not only the participants
        self.connected_nodes
            .iter()
            .map(|node| (node.clone(), Message::NetworkKey(record.clone())))
            .collect()
    }

    /// Handles a DTSS message. Returns the answer's body and the messages to send afterwards.
    pub(crate) fn handle_dtss(
        &mut self,
        message: SignedDtssMessage,
    ) -> CleytoResult<(Option<Vec<u8>>, Vec<Outgoing>)> {
        if !message.verify() {
            return Err(dtss_error("DTSS message with an invalid signature"));
        }
        let from = message.from.clone();

        match message.payload {
            DtssPayload::DkgRound1 {
                epoch,
                participants,
                threshold,
                package,
            } => {
                self.check_dkg(epoch, &participants, threshold, &from)?;
                // The invitation of another participant starts this node's part too
                let mut outgoing =
                    self.start_dkg(epoch, participants.clone())?;

                let key = (epoch, participants.clone());
                let session =
                    self.dtss.sessions.get_mut(&key).expect("Started above");
                if let Some(packages) =
                    session.receive_round1(&from, &package)?
                {
                    let mut round2 = Vec::new();
                    for (to, package) in packages {
                        let Some(node) = self.node_info_of(&to) else {
                            continue;
                        };
                        let payload = DtssPayload::DkgRound2 {
                            epoch,
                            participants: participants.clone(),
                            encrypted_package: to.encrypt(&package)?,
                        };
                        round2.push((
                            node,
                            Message::Dtss(SignedDtssMessage::new(
                                &self.identity,
                                payload,
                            )),
                        ));
                    }
                    if let Some(sent) = self.dtss.sent.get_mut(&key) {
                        sent.extend(round2.iter().cloned());
                    }
                    outgoing.extend(round2);
                }
                outgoing.extend(self.finish_dkg(&key));
                Ok((None, outgoing))
            }
            DtssPayload::DkgRound2 {
                epoch,
                participants,
                encrypted_package,
            } => {
                let key = (epoch, participants);
                let package =
                    self.identity.decrypt(&encrypted_package).ok_or_else(
                        || dtss_error("Could not decrypt the round 2 package"),
                    )?;
                let session =
                    self.dtss.sessions.get_mut(&key).ok_or_else(|| {
                        dtss_error("Round 2 package of an unknown DKG")
                    })?;
                session.receive_round2(&from, &package)?;
                Ok((None, self.finish_dkg(&key)))
            }
            DtssPayload::SignCommit { authorization } => {
                let (key_package, _) =
                    self.share_to_authorize(&authorization)?;
                let (nonces, commitments) = dtss::commit(&key_package)?;
                self.dtss
                    .nonces
                    .insert((signing_session(&authorization), from), nonces);
                Ok((Some(commitments), Vec::new()))
            }
            DtssPayload::SignShare {
                authorization,
                signing_package,
            } => {
                let (key_package, _) =
                    self.share_to_authorize(&authorization)?;
                // Only sign what was agreed
                if dtss::signing_package_message(&signing_package)?
                    != authorization.message()
                {
                    return Err(dtss_error(
                        "The signing package has another message",
                    ));
                }
                let nonces = self
                    .dtss
                    .nonces
                    .remove(&(signing_session(&authorization), from))
                    .ok_or_else(|| {
                        dtss_error("No commitments for this authorization")
                    })?;
                let share =
                    dtss::sign(&signing_package, &nonces, &key_package)?;
                Ok((Some(share), Vec::new()))
            }
        }
    }

    /// A signer only helps authorizing a real deposit of this node's chain, with enough
    /// confirmations, with the latest CVR
    fn share_to_authorize(
        &self,
        authorization: &DepositAuthorization,
    ) -> CleytoResult<(KeyPackage, PublicKeyPackage)> {
        let offline = &self.chain.offline;
        offline
            .check_authorization_request(
                authorization,
                self.chain.get_last_index() + 1,
            )
            .map_err(dtss_error)?;
        let key = offline
            .latest_network_key()
            .filter(|key| key.epoch == authorization.epoch)
            .ok_or_else(|| {
                dtss_error("Authorization with an old network key")
            })?;
        self.dtss
            .shares
            .get(&key.verifying_key)
            .cloned()
            .ok_or_else(|| {
                dtss_error("This node has no share of the network key")
            })
    }

    pub(crate) fn add_pending_network_key(
        &mut self,
        record: NetworkKeyRecord,
    ) -> bool {
        let pending = &mut self.pending_offline.network_keys;
        if record.epoch < self.chain.offline.network_keys.len() as u64
            || pending.contains(&record)
            || self
                .chain
                .offline
                .check_network_key(
                    &NetworkKeyRecord {
                        // Only the contents are checked, the order is checked when mining
                        epoch: self.chain.offline.network_keys.len() as u64,
                        ..record.clone()
                    },
                    &self.chain.blocks_mined_by(),
                )
                .is_err()
        {
            return false;
        }
        pending.push(record);
        true
    }

    pub(crate) fn add_pending_authorization(
        &mut self,
        authorization: DepositAuthorization,
    ) -> bool {
        let height = self.chain.get_last_index() + 1;
        if self.pending_offline.authorizations.contains(&authorization)
            || self
                .chain
                .offline
                .check_authorization(&authorization, height)
                .is_err()
        {
            return false;
        }
        self.pending_offline.authorizations.push(authorization);
        true
    }

    /// Resynchronizations are checked against the chain before being accepted
    pub(crate) fn add_pending_resync(
        &mut self,
        record: ResyncRecord,
    ) -> CleytoResult<bool> {
        if self.pending_offline.resyncs.contains(&record) {
            return Ok(false);
        }
        let mut offline = self.chain.offline.clone();
        let mut utxos = self.chain.utxos.clone();
        offline
            .settle_resync(&record, &mut utxos)
            .map_err(CleytonError::OfflineError)?;
        self.pending_offline.resyncs.push(record);
        Ok(true)
    }

    /// The pending offline data that is valid on top of the current chain, to be mined
    pub(crate) fn offline_data_to_mine(&self) -> OfflineBlockData {
        let height = self.chain.get_last_index() + 1;
        let mut offline: OfflineState = self.chain.offline.clone();
        let mut utxos = self.chain.utxos.clone();
        let mined = self.chain.blocks_mined_by();
        let mut data = OfflineBlockData::default();

        let mut records = self.pending_offline.network_keys.clone();
        records.sort_by_key(|r| r.epoch);
        for record in records {
            if offline.check_network_key(&record, &mined).is_ok() {
                offline.network_keys.push(record.clone());
                data.network_keys.push(record);
            }
        }
        for authorization in &self.pending_offline.authorizations {
            if offline.check_authorization(authorization, height).is_ok() {
                offline.apply_authorization(authorization.clone());
                data.authorizations.push(authorization.clone());
            }
        }
        for record in &self.pending_offline.resyncs {
            let (mut try_offline, mut try_utxos) =
                (offline.clone(), utxos.clone());
            if try_offline.settle_resync(record, &mut try_utxos).is_ok() {
                (offline, utxos) = (try_offline, try_utxos);
                data.resyncs.push(record.clone());
            }
        }
        data
    }

    /// Drops the pending offline data that got on the chain or is no longer valid
    fn prune_pending_offline(&mut self) {
        let height = self.chain.get_last_index() + 1;
        let on_chain = self.chain.offline.network_keys.len() as u64;
        self.pending_offline
            .network_keys
            .retain(|record| record.epoch >= on_chain);
        let offline = self.chain.offline.clone();
        self.pending_offline
            .authorizations
            .retain(|a| offline.check_authorization(a, height).is_ok());
        let utxos = self.chain.utxos.clone();
        self.pending_offline.resyncs.retain(|record| {
            offline
                .clone()
                .settle_resync(record, &mut utxos.clone())
                .is_ok()
        });
    }

    /// Work to do after the chain changed: start a DKG if the eligible nodes changed, and find
    /// the deposits this node must coordinate the authorization of
    pub(crate) fn dtss_after_update(&mut self) -> (Vec<Outgoing>, Vec<Txid>) {
        self.prune_pending_offline();
        let mut outgoing = Vec::new();
        let me = self.identity.public_key();

        // DKGs of past epochs will never finish, the ones of this epoch are retried
        let epoch = self.chain.offline.network_keys.len() as u64;
        self.dtss.sessions.retain(|(e, _), _| *e >= epoch);
        self.dtss.sent.retain(|(e, _), _| *e >= epoch);
        for messages in self.dtss.sent.values() {
            outgoing.extend(messages.iter().cloned());
        }

        let eligible: Vec<PublicKey> = self
            .eligible_nodes()
            .iter()
            .filter_map(|node| node.der_key().ok())
            .collect();
        let mut participants = eligible;
        participants.sort();
        let changed = self
            .chain
            .offline
            .latest_network_key()
            .is_none_or(|key| key.participants != participants);
        let already_done =
            self.pending_offline.network_keys.iter().any(|record| {
                record.epoch == epoch && record.participants == participants
            });
        if participants.len() >= MIN_NODES_FOR_CAR
            && participants.contains(&me)
            && changed
            && !already_done
        {
            match self.start_dkg(epoch, participants) {
                Ok(messages) => outgoing.extend(messages),
                Err(e) => {
                    self.log_error(format!("Could not start the DKG: {e}"))
                }
            }
        }

        let mut to_coordinate = Vec::new();
        if let Some(key) = self.chain.offline.latest_network_key().cloned() {
            if self.dtss.has_share_of(&key) {
                let next_height = self.chain.get_last_index() + 1;
                for (txid, deposit) in
                    self.chain.offline.deposits_to_authorize(next_height)
                {
                    let already = self
                        .pending_offline
                        .authorizations
                        .iter()
                        .any(|a| a.deposit_txid == txid);
                    if already || self.dtss.authorizing.contains(&txid) {
                        continue;
                    }
                    let waited = next_height
                        - (deposit.height
                            + crate::chain::utils::DEPOSIT_CONFIRMATIONS);
                    let turn = (deposit.height
                        + waited / COORDINATOR_TURN_BLOCKS)
                        as usize;
                    if key.participants[turn % key.participants.len()] == me {
                        self.dtss.authorizing.insert(txid);
                        to_coordinate.push(txid);
                    }
                }
            }
        }
        (outgoing, to_coordinate)
    }

    fn log_error(&self, message: String) {
        eprintln!("{message}");
    }
}

impl OfflineState {
    /// Same checks as `check_authorization`, without the signature (being made)
    pub fn check_authorization_request(
        &self,
        authorization: &DepositAuthorization,
        height: u64,
    ) -> Result<(), String> {
        let deposit = self
            .deposits
            .get(&authorization.deposit_txid)
            .ok_or("Authorization of an unknown deposit")?;
        if deposit.height + crate::chain::utils::DEPOSIT_CONFIRMATIONS > height
        {
            return Err("Deposit without enough confirmations".into());
        }
        if self
            .authorizations
            .contains_key(&authorization.deposit_txid)
        {
            return Err("Deposit already authorized".into());
        }
        if deposit.coin != authorization.coin
            || deposit.coin.output.owner != authorization.ovk
        {
            return Err("Authorization doesn't match the deposit".into());
        }
        Ok(())
    }
}

/// Sends the messages, without holding the state's lock
pub(crate) fn deliver(outgoing: Vec<Outgoing>) {
    for (node, message) in outgoing {
        let nodes = HashSet::from([node]);
        send_message(&message, &nodes, None);
    }
}

/// Coordinates the threshold signature of a deposit's authorization: asks the other holders of
/// the CAR for their commitments, builds the signing package with `threshold` of them, gets
/// their shares and aggregates them into σ_rede(txd), which is then sent to every node.
pub(crate) fn coordinate_authorization(
    state: &Arc<Mutex<NodeState>>,
    txid: Txid,
) {
    let result = try_coordinate_authorization(state, txid);
    let mut guard = state.lock().unwrap();
    guard.dtss.authorizing.remove(&txid);
    if let Err(e) = result {
        guard.log_error(format!("Authorization of a deposit failed: {e}"));
    }
}

fn ask(node: &ConnectedNodeInfo, message: &Message) -> CleytoResult<Vec<u8>> {
    let body = async_std::task::block_on(send_message_to_connected_node(
        node, message,
    ))?;
    Ok(serde_json::from_str(&body)?)
}

fn try_coordinate_authorization(
    state: &Arc<Mutex<NodeState>>,
    txid: Txid,
) -> CleytoResult<()> {
    let (authorization, key, signers, identity_message) = {
        let guard = state.lock().unwrap();
        let key = guard
            .chain
            .offline
            .latest_network_key()
            .cloned()
            .ok_or_else(|| dtss_error("No network key"))?;
        let deposit = guard
            .chain
            .offline
            .deposits
            .get(&txid)
            .cloned()
            .ok_or_else(|| dtss_error("Unknown deposit"))?;
        let authorization = DepositAuthorization::unsigned(
            txid,
            deposit.coin.output.owner.clone(),
            deposit.coin,
            key.epoch,
        );
        let me = guard.identity.public_key();
        let signers: Vec<(PublicKey, ConnectedNodeInfo)> = key
            .participants
            .iter()
            .filter(|participant| **participant != me)
            .filter_map(|participant| {
                guard
                    .node_info_of(participant)
                    .map(|node| (participant.clone(), node))
            })
            .collect();
        let commit = Message::Dtss(SignedDtssMessage::new(
            &guard.identity,
            DtssPayload::SignCommit {
                authorization: authorization.clone(),
            },
        ));
        (authorization, key, signers, commit)
    };

    // Round 1: this node's commitments plus enough of the others'
    let needed = key.threshold as usize;
    let mut commitments: BTreeMap<PublicKey, Vec<u8>> = BTreeMap::new();
    let mut chosen = Vec::new();
    {
        let mut guard = state.lock().unwrap();
        let (my_commitments, my_key) = {
            let (key_package, _) = guard.share_to_authorize(&authorization)?;
            let (nonces, commitments) = dtss::commit(&key_package)?;
            let me = guard.identity.public_key();
            guard
                .dtss
                .nonces
                .insert((signing_session(&authorization), me.clone()), nonces);
            (commitments, me)
        };
        commitments.insert(my_key, my_commitments);
    }
    for (participant, node) in &signers {
        if commitments.len() == needed {
            break;
        }
        if let Ok(commitment) = ask(node, &identity_message) {
            commitments.insert(participant.clone(), commitment);
            chosen.push((participant.clone(), node.clone()));
        }
    }
    if commitments.len() < needed {
        return Err(dtss_error("Not enough signers available"));
    }

    // Round 2
    let signing_package =
        dtss::signing_package(&commitments, &authorization.message())?;
    let (share_message, public, my_share, my_key) = {
        let mut guard = state.lock().unwrap();
        let (key_package, public) = guard.share_to_authorize(&authorization)?;
        let me = guard.identity.public_key();
        let nonces = guard
            .dtss
            .nonces
            .remove(&(signing_session(&authorization), me))
            .ok_or_else(|| dtss_error("Lost this node's nonces"))?;
        let my_share = dtss::sign(&signing_package, &nonces, &key_package)?;
        let message = Message::Dtss(SignedDtssMessage::new(
            &guard.identity,
            DtssPayload::SignShare {
                authorization: authorization.clone(),
                signing_package: signing_package.clone(),
            },
        ));
        (message, public, my_share, guard.identity.public_key())
    };
    let mut shares = BTreeMap::from([(my_key, my_share)]);
    for (participant, node) in &chosen {
        shares.insert(participant.clone(), ask(node, &share_message)?);
    }

    let mut authorization = authorization;
    authorization.signature =
        dtss::aggregate(&signing_package, &shares, &public)?;
    if !authorization.verify(std::slice::from_ref(&key)) {
        return Err(dtss_error("The aggregated signature is invalid"));
    }

    let connected = {
        let mut guard = state.lock().unwrap();
        guard.add_pending_authorization(authorization.clone());
        guard.connected_nodes.clone()
    };
    send_message(
        &Message::DepositAuthorization(authorization),
        &connected,
        None,
    );
    Ok(())
}

/// Adds the offline data waiting to be mined to a candidate block
pub(crate) fn fill_offline_data(state: &NodeState, block: &mut Block) {
    let data = state.offline_data_to_mine();
    if !data.is_empty() {
        block.set_offline_data(data);
    }
}
