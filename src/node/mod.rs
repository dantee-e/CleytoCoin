pub mod data;
pub mod dtss;
pub mod identity;
pub mod logger;
pub mod ui;

mod db_interactions;
mod miner;
pub(crate) mod resolve_requests;
mod stream;
pub mod sync;
mod thread_pool;
mod utils;

pub use resolve_requests::messages::{GetDataMessage, Message};

use crate::chain::block::Block;
use crate::chain::utxo::PublicKey;
use crate::chain::{transaction::Transaction, Chain};
use crate::configs::ConfigPaths;
use crate::error_handling::CleytoResult;
use crate::node::identity::NodeIdentity;
use crate::node::logger::Logger;
use crate::remove_name_from_running_servers;
use core::panic;
use directories::ProjectDirs;
use once_cell::sync::Lazy;
use resolve_requests::endpoints::resolve_endpoint;
use resolve_requests::methods::{HTTPParseError, HTTPRequest};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fs::{self};
use std::net::SocketAddr;
use std::os::unix::net::UnixListener;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use std::{
    collections::HashMap,
    io::{prelude::*, BufReader, Read},
    net::TcpListener,
    sync::{Arc, Mutex},
    thread,
};
pub use stream::Stream;
use thread_pool::custom_thread_pool::ThreadPool;

#[derive(Serialize, Deserialize, PartialEq, Hash, Eq, Clone, Debug)]
pub struct ConnectedNodeInfo {
    /// PEM of the node's public key
    pub public_key: Vec<u8>,
    pub address: SocketAddr,
}

impl ConnectedNodeInfo {
    /// The node's key as DER, the format used in outputs and as `Block::miner_key`
    pub fn der_key(&self) -> CleytoResult<PublicKey> {
        PublicKey::from_pem(&self.public_key)
    }
}

#[derive(Serialize, Deserialize)]
pub struct NodeState {
    pub status: bool,
    chain: Chain,
    transactions_pool: Vec<Transaction>,
    connected_nodes: HashSet<ConnectedNodeInfo>,

    /// Regenerated on every start, a node's identity lives as long as the process
    #[serde(skip)]
    identity: NodeIdentity,

    /// Address this node listens on, set when it starts running
    #[serde(skip)]
    address: Option<SocketAddr>,

    /// DKG sessions, key shares of the CAR and signatures in progress
    #[serde(skip)]
    pub(crate) dtss: dtss::DtssState,

    /// CVRs, deposit authorizations and resynchronizations waiting to be mined
    #[serde(skip)]
    pub(crate) pending_offline: crate::offline::resync::OfflineBlockData,
}
impl NodeState {
    pub fn new(
        status: bool,
        chain: Chain,
        transactions_pool: Vec<Transaction>,
        connected_nodes: HashSet<ConnectedNodeInfo>,
    ) -> Self {
        Self {
            status,
            chain,
            transactions_pool,
            connected_nodes,
            identity: NodeIdentity::generate(),
            address: None,
            dtss: dtss::DtssState::default(),
            pending_offline: Default::default(),
        }
    }

    /// Called after every change to the chain: drops the pool's transactions that are no
    /// longer valid (their inputs were spent by the new blocks)
    fn on_update(&mut self) {
        self.transactions_pool =
            self.chain.filter_valid_pool(&self.transactions_pool);
    }

    pub fn push_to_transaction_pool(&mut self, transaction: Transaction) {
        self.transactions_pool.push(transaction);
    }

    /// Adds the block without validating it
    pub fn push_to_chain(&mut self, block: Block) {
        self.chain.add_block_unchecked(block);
        self.on_update();
    }

    /// Validates the block and adds it on top of the chain
    pub fn try_push_to_chain(&mut self, block: Block) -> CleytoResult<()> {
        self.chain.try_add_block(block)?;
        self.on_update();
        Ok(())
    }

    /// Replaces the chain (after a chain conflict was resolved in favour of `chain`). The
    /// transactions of the dropped blocks go back to the pool if they are still valid.
    pub fn replace_chain(&mut self, chain: Chain) {
        let fork_height = self
            .chain
            .blocks
            .iter()
            .zip(chain.blocks.iter())
            .take_while(|(mine, theirs)| mine.hash() == theirs.hash())
            .count();

        let dropped_blocks = &self.chain.blocks[fork_height..];
        let dropped = dropped_blocks
            .iter()
            .flat_map(|block| block.transactions().iter().skip(1).cloned());
        let pool: Vec<Transaction> =
            dropped.chain(self.transactions_pool.drain(..)).collect();

        // The offline data of the dropped blocks goes back to be mined again too. The invalid
        // part is pruned after the update.
        for block in dropped_blocks {
            let data = block.offline_data();
            let pending = &mut self.pending_offline;
            pending
                .network_keys
                .extend(data.network_keys.iter().cloned());
            pending
                .authorizations
                .extend(data.authorizations.iter().cloned());
            pending.resyncs.extend(data.resyncs.iter().cloned());
        }

        self.chain = chain;
        self.transactions_pool = pool;
        self.on_update();
    }

    pub fn chain(&self) -> &Chain {
        &self.chain
    }
    pub fn transactions_pool(&self) -> &Vec<Transaction> {
        &self.transactions_pool
    }
    pub fn pending_offline(&self) -> &crate::offline::resync::OfflineBlockData {
        &self.pending_offline
    }
    /// Whether this node holds a share of the latest CAR
    pub fn holds_car_share(&self) -> bool {
        self.chain
            .offline
            .latest_network_key()
            .is_some_and(|key| self.dtss.has_share_of(key))
    }
    pub fn connected_nodes(&self) -> &HashSet<ConnectedNodeInfo> {
        &self.connected_nodes
    }
    pub fn add_connected_node(&mut self, node: ConnectedNodeInfo) -> bool {
        if Some(node.address) == self.address {
            return false;
        }
        self.connected_nodes.insert(node)
    }
    pub fn identity(&self) -> &NodeIdentity {
        &self.identity
    }
    pub fn set_identity(&mut self, identity: NodeIdentity) {
        self.identity = identity;
    }
    pub fn address(&self) -> Option<SocketAddr> {
        self.address
    }
    /// How this node is known to the others, None before it starts running
    pub fn self_info(&self) -> Option<ConnectedNodeInfo> {
        self.address.map(|address| self.identity.info(address))
    }

    /// Nodes that can hold a part of the CAR: those who mined at least
    /// `MIN_BLOCKS_TO_BE_ELIGIBLE` blocks of the current chain (blocks of dropped forks don't
    /// count) and that this node knows how to reach (or itself). Sorted by key, so every node
    /// with the same chain and peers computes the same list.
    pub fn eligible_nodes(&self) -> Vec<ConnectedNodeInfo> {
        let mined = self.chain.blocks_mined_by();
        let mut known: Vec<ConnectedNodeInfo> =
            self.connected_nodes.iter().cloned().collect();
        known.extend(self.self_info());

        let mut eligible: Vec<ConnectedNodeInfo> = known
            .into_iter()
            .filter(|node| {
                node.der_key().is_ok_and(|key| {
                    mined.get(&key).copied().unwrap_or(0)
                        >= crate::chain::utils::MIN_BLOCKS_TO_BE_ELIGIBLE
                })
            })
            .collect();
        eligible.sort_by(|a, b| a.public_key.cmp(&b.public_key));
        eligible.dedup_by(|a, b| a.public_key == b.public_key);
        eligible
    }
}
impl Default for NodeState {
    fn default() -> Self {
        NodeState::new(true, Chain::new(vec![]), Vec::new(), HashSet::new())
    }
}

/// How a node runs
#[derive(Clone)]
pub struct RunOptions {
    pub port: u16,
    /// Mine blocks with the transactions of the pool
    pub mine: bool,
    /// Minimum time between two blocks mined by this node, so that it doesn't flood the network
    /// with empty blocks
    pub min_block_interval: Duration,
    /// Address of the discovery server, where the node registers and finds the others
    pub discovery: Option<SocketAddr>,
    /// PEM private key the node uses as identity, receiving the rewards of the blocks it mines.
    /// A new one is generated when not given.
    pub key_file: Option<PathBuf>,
}
impl Default for RunOptions {
    fn default() -> Self {
        Self {
            port: Node::DEFAULT_PORT,
            mine: false,
            min_block_interval: Duration::from_secs(1),
            discovery: None,
            key_file: None,
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
struct NodeConfig {
    log_path: PathBuf,
}
impl Default for NodeConfig {
    fn default() -> Self {
        let proj_dirs =
            ProjectDirs::from("", "CleytoCoin Big Mean Corp", "cleyto_coin")
                .expect("Could not find the config directory");
        Self {
            log_path: proj_dirs.data_dir().join("logs.log"),
        }
    }
}

#[derive(Serialize, Deserialize)]
pub struct Node {
    pub state: Arc<Mutex<NodeState>>,

    // The logs are manually saved on shutdown and reloaded on initialization
    #[serde(skip)]
    logger: Arc<logger::Logger>,

    // The configs are best reloaded with every initialization
    #[serde(skip)]
    config: NodeConfig,

    // The name, for when you finally need to kill it
    pub name: String,

    // All the socket path accesses should be made from here, never manually, to avoid bugs
    pub socket_location: PathBuf,
}

static NUMBER_OF_THREADS_IN_THREAD_POOL: Lazy<usize> = Lazy::new(num_cpus::get);

// 0 = None
// 1 = Prod
// 2 = Debug
pub const LOG_LEVEL: u8 = 2;

fn load_config() -> NodeConfig {
    let proj_dirs =
        ProjectDirs::from("", "CleytoCoin Big Mean Corp", "cleyto_coin")
            .expect("Could not find the config directory");
    let config_path = proj_dirs.config_dir().join("config.toml");

    if let Ok(contents) = fs::read_to_string(&config_path) {
        toml::from_str(&contents).expect("Invalid config format")
    } else {
        fs::create_dir_all(proj_dirs.config_dir())
            .expect("Could not create config directories");

        let default_cfg = NodeConfig::default();
        let toml_str = toml::to_string_pretty(&default_cfg).unwrap();
        fs::write(&config_path, &toml_str)
            .expect("Couldn't write default config");
        default_cfg
    }
}

impl Node {
    // these configurations should be moved to a file
    pub const DEFAULT_PORT: u16 = 9473;
    pub const REFRESH_RATE_SERVER_IN_MS: u64 = 50;

    pub fn new(chain: Chain, name: String) -> (Node, Arc<Logger>) {
        let config = load_config();
        let logger = Arc::new(
            Logger::read_logs_file(&config.log_path)
                .unwrap_or_else(|_| Logger::new()),
        );
        let logger_clone = Arc::clone(&logger);
        let socket_location = PathBuf::from(format!(
            "{}/{}.sock:",
            ConfigPaths::get().sockets_dir,
            name
        ));

        println!(
            "Creating node with name {name} and socket {}",
            socket_location.to_string_lossy()
        );
        (
            Node {
                state: Arc::new(Mutex::new(NodeState::new(
                    true,
                    chain,
                    Vec::new(),
                    HashSet::new(),
                ))),
                logger,
                config,
                name,
                socket_location,
            },
            logger_clone,
        )
    }

    pub(crate) fn parse_http_request<R: Read>(
        buf_reader: &mut BufReader<R>,
    ) -> Result<HTTPRequest, HTTPParseError> {
        let mut http_headers: HashMap<String, String> = HashMap::new();

        let mut line = String::new();

        // reading status_line

        match buf_reader.read_line(&mut line) {
            Ok(n) if (n > 0) => n,
            Ok(_) => return Err(HTTPParseError::InvalidStatusLine),
            Err(_) => return Err(HTTPParseError::InvalidStatusLine),
        };

        let status_line: String = line.trim().to_string();

        let mut tokens = status_line.split(' ');
        let (method, path, http_version) = (
            tokens
                .next()
                .ok_or(HTTPParseError::InvalidRequestLine)?
                .to_string(),
            tokens
                .next()
                .ok_or(HTTPParseError::InvalidRequestLine)?
                .to_string(),
            tokens
                .next()
                .ok_or(HTTPParseError::InvalidRequestLine)?
                .to_string(),
        );

        // reading headers
        loop {
            line.clear();

            if buf_reader.read_line(&mut line).is_err() {
                return Err(HTTPParseError::InvalidRequestLine);
            }

            let line = line.trim_end().to_string();

            if line.is_empty() {
                break;
            }

            if let Some((key, value)) = line.split_once(":") {
                // Header names are case insensitive
                http_headers.insert(
                    key.trim().to_ascii_lowercase(),
                    value.trim().to_string(),
                );
            } else {
                return Err(HTTPParseError::InvalidRequestLine);
            };
        }

        // If method is GET, return before trying to read the body
        if method == "GET" {
            return Ok(HTTPRequest::new(
                None,
                method,
                PathBuf::from(path),
                http_version,
                http_headers,
                None,
            ));
        }

        // getting content_length from headers
        let content_length = match http_headers.get("content-length") {
            Some(value) => match value.parse::<usize>() {
                Ok(length) => length,
                Err(_) => {
                    return Err(HTTPParseError::MissingContentLength);
                }
            },
            None => {
                return Err(HTTPParseError::MissingContentLength);
            }
        };

        // reading body
        let mut body = vec![0; content_length];
        if let Err(e) = buf_reader.read_exact(&mut body) {
            eprintln!("Error reading body: {}", e);
            return Err(HTTPParseError::InvalidRequestLine);
        }

        let http_body: Option<String> =
            Some(String::from_utf8_lossy(&body).to_string());

        if method == "POST" {
            return Ok(HTTPRequest::new(
                None,
                method,
                PathBuf::from(path),
                http_version,
                http_headers,
                http_body,
            ));
        }

        Err(HTTPParseError::InvalidStatusLine)
    }

    pub fn handle_connection(
        state: Arc<Mutex<NodeState>>,
        stream: Box<dyn Stream>,
    ) -> Result<Option<String>, Option<String>> {
        let mut buf_reader = BufReader::new(stream);

        let mut request_object: HTTPRequest =
            match Self::parse_http_request(&mut buf_reader) {
                Ok(value) => value,
                Err(e) => {
                    return Err(Some(format!(
                        "Error processing HTTP request: {e}"
                    )));
                }
            };

        let stream = buf_reader.into_inner();
        request_object.set_stream(stream);

        resolve_endpoint(state, request_object)
    }

    pub fn run(&mut self, default: bool, selected_port: u16) {
        let port: u16 = if default {
            Self::DEFAULT_PORT
        } else {
            match selected_port {
                port if (1..=65535).contains(&port) => port,
                _ => {
                    println!(
                        "Invalid port! Using default: {}",
                        Self::DEFAULT_PORT
                    );
                    Self::DEFAULT_PORT
                }
            }
        };

        self.run_with(RunOptions {
            port,
            ..RunOptions::default()
        });
    }

    pub fn run_with(&mut self, options: RunOptions) {
        let port = options.port;
        println!("Running node of name {}", self.name);

        if let Some(key_file) = &options.key_file {
            let pem =
                fs::read(key_file).expect("Could not read the node's key file");
            let key = openssl::pkey::PKey::private_key_from_pem(&pem)
                .expect("Invalid node key (it must be a PEM without password)");
            self.state
                .lock()
                .unwrap()
                .set_identity(NodeIdentity::from_key(key.into()));
        }

        let tcp_listener = match TcpListener::bind(format!("127.0.0.1:{port}"))
        {
            Ok(l) => l,
            Err(_) => panic!("Trying to create another node in the same port"),
        };
        self.state.lock().unwrap().address =
            Some(tcp_listener.local_addr().unwrap());

        // Background work, stopped together with the node
        let stop = Arc::new(AtomicBool::new(false));
        let mut background = Vec::new();
        if let Some(discovery) = options.discovery {
            let state = Arc::clone(&self.state);
            let stop = Arc::clone(&stop);
            let logger = Arc::clone(&self.logger);
            background.push(thread::spawn(move || {
                sync::discovery_loop(state, discovery, stop, logger)
            }));
        }
        if options.mine {
            let state = Arc::clone(&self.state);
            let stop = Arc::clone(&stop);
            let logger = Arc::clone(&self.logger);
            let interval = options.min_block_interval;
            background.push(thread::spawn(move || {
                miner::mining_loop(state, stop, interval, logger)
            }));
        }

        tcp_listener
            .set_nonblocking(true)
            .expect("Cannot set non-blocking");

        let thread_pool =
            match ThreadPool::new(*NUMBER_OF_THREADS_IN_THREAD_POOL) {
                Ok(value) => value,
                Err(e) => panic!("{e}"),
            };

        // The termination signal will come from a socket
        let parent = self.socket_location.parent().unwrap();
        std::fs::create_dir_all(parent)
            .expect("Could not create dirs for parent socket");

        let mut read_buffer: [u8; 100] = [0u8; 100];

        let unix_listener = UnixListener::bind(self.socket_location.clone())
            .expect("Could not bind to socket");
        unix_listener
            .set_nonblocking(true)
            .expect("Could not set non-blocking");
        println!(
            "Listening on socket {}",
            self.socket_location.to_string_lossy()
        );

        loop {
            if let Ok((mut listener, _)) = unix_listener.accept() {
                let command: Option<&str> =
                    match listener.read(&mut read_buffer) {
                        Ok(n) => str::from_utf8(&read_buffer[..n]).ok(),
                        Err(_) => None,
                    };

                match command {
                    Some("kill") => {
                        break;
                    }
                    Some(&_) => {}
                    None => {}
                }
            }
            // Check for local signal

            // Try accepting a connection
            match tcp_listener.accept() {
                Ok((stream, _)) => {
                    let logger = Arc::clone(&self.logger);
                    let state = Arc::clone(&self.state);
                    thread_pool.execute(move || {
                        match Self::handle_connection(state, Box::new(stream)) {
                            Ok(Some(value)) => {
                                logger.log(value);
                            }
                            Err(Some(value)) => logger.log_error(value),
                            _ => {}
                        };
                    })
                }
                Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(
                        Self::REFRESH_RATE_SERVER_IN_MS,
                    ));
                }
                Err(e) => {
                    eprintln!("Error accepting connection: {}", e);
                    break;
                }
            }
        }
        stop.store(true, Ordering::Relaxed);
        for handle in background {
            let _ = handle.join();
        }

        let _ = std::fs::remove_file(self.socket_location.clone());
        remove_name_from_running_servers(self.name.clone());
        println!("Dropping thread pool");
    }
}

impl Drop for Node {
    fn drop(&mut self) {
        println!("Deleting socket file and closing connection");

        match self.logger.write_logs_file(&self.config.log_path) {
            Ok(_) => {}
            Err(e) => eprintln!("Error saving log file: {e:?}"),
        }
    }
}
