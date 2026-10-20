use crate::{
    chain::{
        transaction::{self, Transaction},
        utxo::{TransactionInput, TransactionOutput, UTXO},
        wallet::{Wallet, WalletPK},
        Chain,
    },
    configs::{ConfigPaths, SERVERS_NAMES_LIST},
    error_handling::{CleytoResult, CleytonError, TransactionError},
    node::{ui::App, Message, RunOptions},
};
use openssl::pkey::{PKey, Private, Public};
use reqwest::{Client, StatusCode};
use std::{
    io::Write,
    os::unix::net::UnixStream,
    path::PathBuf,
    process::{Command, Stdio},
};
use std::{sync::Arc, thread};

pub mod chain;
mod configs;
pub mod discovery;
pub mod dtss;
pub mod error_handling;
pub mod node;
pub mod offline;

pub use configs::{
    add_name_to_running_servers, new_server_name,
    remove_name_from_running_servers,
};

/// Node the wallet commands talk to when no other is given
pub const DEFAULT_NODE_URL: &str = "http://localhost:9473";

/// Sends a message to the node's /messages endpoint, returns the status and the body
async fn post_message(
    node_url: &str,
    message: &Message,
) -> CleytoResult<(StatusCode, String)> {
    let body = serde_json::to_string(message)?;
    let response = Client::new()
        .post(format!("{node_url}/messages"))
        .header("Content-Type", "application/json")
        .body(body)
        .send()
        .await
        .map_err(|e| TransactionError::ConnectionError(e.to_string()))?;
    let status = response.status();
    let text = response
        .text()
        .await
        .map_err(|e| TransactionError::ConnectionError(e.to_string()))?;
    Ok((status, text))
}

/// Asks the node for the unspent outputs owned by `owner`
pub async fn fetch_utxos(
    node_url: &str,
    owner: &chain::utxo::PublicKey,
) -> CleytoResult<Vec<UTXO>> {
    let (_, text) =
        post_message(node_url, &Message::GetUtxos(owner.clone())).await?;
    Ok(serde_json::from_str(&text)?)
}

/// The CVRs the network published, for offline wallets to trust
pub async fn fetch_network_keys(
    node_url: &str,
) -> CleytoResult<Vec<offline::authorization::NetworkKeyRecord>> {
    let (_, text) = post_message(node_url, &Message::GetNetworkKeys).await?;
    Ok(serde_json::from_str(&text)?)
}

/// σ_rede(txd) of a deposit, None while the network didn't authorize it
pub async fn fetch_deposit_authorization(
    node_url: &str,
    deposit_txid: [u8; 32],
) -> CleytoResult<Option<offline::authorization::DepositAuthorization>> {
    let (status, text) =
        post_message(node_url, &Message::GetDepositAuthorization(deposit_txid))
            .await?;
    if status != StatusCode::OK {
        return Ok(None);
    }
    Ok(Some(serde_json::from_str(&text)?))
}

/// Submits an offline wallet's local chain for resynchronization
pub async fn submit_resync(
    node_url: &str,
    record: offline::resync::ResyncRecord,
) -> CleytoResult<()> {
    let (status, text) =
        post_message(node_url, &Message::Resync(record)).await?;
    if status != StatusCode::OK {
        return Err(CleytonError::OfflineError(format!(
            "The node refused the resynchronization: {text}"
        )));
    }
    Ok(())
}

pub async fn send_transaction_to(
    node_url: &str,
    transaction: transaction::Transaction,
) -> CleytoResult<()> {
    let client = Client::new();

    let transaction_json = transaction.serialize();

    // Send the POST request
    let response = client
        .post(format!("{node_url}/submit-transaction"))
        .header("Content-Type", "application/json")
        .body(transaction_json)
        .send()
        .await
        .map_err(|e| TransactionError::ConnectionError(e.to_string()))?;

    // Check the response status
    let status = response.status();
    let response_body = response.text().await.unwrap_or_default();
    match status {
        StatusCode::OK => Ok(()),

        _ => Err(CleytonError::TransactionError(
            TransactionError::ConnectionError(format!(
                "Error: {status}\n{response_body}"
            )),
        )),
    }
}

pub fn read_key_string_or_file(
    string: &Option<String>,
    file: &Option<PathBuf>,
) -> String {
    if let Some(s) = string {
        s.clone()
    } else if let Some(path) = file {
        std::fs::read_to_string(path).expect("Failed to read key file")
    } else {
        panic!("Key not provided");
    }
}

pub fn generate(
    private_key_file: &PathBuf,
    public_key_file: &PathBuf,
    password: &Option<String>,
) {
    let (wallet, walletpk) = Wallet::new();

    let parents = [
        private_key_file
            .parent()
            .expect("The path provided has no parent"),
        public_key_file
            .parent()
            .expect("The path provided has no parent"),
    ];

    // Checks to see if parents exist. if not, creates them
    for parent in parents {
        if !parent.exists() {
            std::fs::create_dir_all(parent)
                .expect("Could not create parent directory");
        }
    }

    if let Some(password) = password {
        std::fs::write(
            private_key_file,
            walletpk.to_pem_with_password(password),
        )
        .expect("Could not write new wallet's private key to file");
    } else {
        std::fs::write(private_key_file, walletpk.to_pem())
            .expect("Could not write new wallet's private key to file");
    }

    std::fs::write(public_key_file, wallet.to_pem())
        .expect("Could not write new wallet's public key to file");
}

#[allow(clippy::too_many_arguments)]
pub async fn send(
    node_url: &str,
    recipient_key: Option<String>,
    recipient_key_file: Option<PathBuf>,
    sender_key: Option<String>,
    sender_key_file: Option<PathBuf>,
    password: Option<String>,
    amount: u64,
) -> CleytoResult<()> {
    let recipient_key_str =
        read_key_string_or_file(&recipient_key, &recipient_key_file);
    let sender_key_str = read_key_string_or_file(&sender_key, &sender_key_file);

    // convert to PKey objects
    let sender_pkey: PKey<Private> = if let Some(password) = password {
        PKey::private_key_from_pem_passphrase(
            sender_key_str.as_bytes(),
            password.as_bytes(),
        )
        .expect("Failed to parse sender private key")
    } else {
        PKey::private_key_from_pem(sender_key_str.as_bytes())
            .expect("Failed to parse sender private key")
    };

    let recipient_pkey: PKey<Public> =
        PKey::public_key_from_pem(recipient_key_str.as_bytes())
            .expect("Failed to parse recipient public key");

    // create wallets
    let sender_wallet = WalletPK::from(sender_pkey);
    let recipient_wallet = Wallet::from(recipient_pkey);

    // the wallet only knows its coins by asking the node
    let mut sender_public = sender_wallet.public_wallet();
    sender_public.add_utxos(
        fetch_utxos(node_url, &sender_public.to_public_key()).await?,
    );

    // select the coins to spend
    let coins: Vec<UTXO> = match sender_public.get_utxos(amount) {
        Ok(vec) => vec,
        Err(_) => return Err(TransactionError::InsufficientFunds)?,
    };

    // Create outputs: the payment, plus the change back to the sender
    let input_sum = UTXO::sum(&coins);
    let mut outputs = vec![TransactionOutput::new(amount, &recipient_wallet)];
    let change = input_sum - amount;
    if change > 0 {
        outputs.push(TransactionOutput::new(
            change,
            sender_wallet.public_wallet(),
        ));
    }

    // create transaction
    let mut transaction =
        Transaction::new(TransactionInput::from_utxos(&coins), outputs)?;

    // sign the transaction
    sender_wallet
        .sign_all_owned_inputs_in_transaction(&mut transaction, &coins)
        .expect("Failed on signing of transaction");

    send_transaction_to(node_url, transaction).await
}

pub fn run_server_with_gui(server_name: String) -> color_eyre::Result<()> {
    run_server_with_gui_and_options(server_name, RunOptions::default())
}

pub fn run_server_with_gui_and_options(
    server_name: String,
    options: RunOptions,
) -> color_eyre::Result<()> {
    // Channel to kill thread
    // let rx = Arc::new(Mutex::new(rx));

    let (mut node, logger) = node::Node::new(Chain::new(vec![]), server_name);

    let node_name = node.name.to_string();
    let options_clone = options.clone();
    // Run server thread
    let server = thread::spawn(move || {
        // let rx = Arc::clone(&rx);

        node.run_with(options_clone);
    });

    color_eyre::install()?;
    let terminal = ratatui::init();
    let result = App::new(Arc::clone(&logger), options.port).run(terminal);
    ratatui::restore();

    // Quits server
    kill_node(node_name).expect("Failed to kill node");

    server.join().unwrap();
    result
}

/// Spawns thread with server and return the channel that sends the kill signal
/// Mostly useful for testing
/// Returns the created server's name, to enable killing it later
pub fn run_server_thread(server_name: String) -> String {
    run_server_thread_with_chain(server_name, Chain::new(vec![]))
}

/// Same as run_server_thread, but the node starts with the given chain
pub fn run_server_thread_with_chain(
    server_name: String,
    chain: Chain,
) -> String {
    run_server_thread_with_options(server_name, chain, RunOptions::default()).0
}

/// Same as run_server_thread, with the given chain and options. Also returns the node's state,
/// so tests can look inside it.
pub fn run_server_thread_with_options(
    server_name: String,
    chain: Chain,
    options: RunOptions,
) -> (String, Arc<std::sync::Mutex<node::NodeState>>) {
    let (mut node, _) = node::Node::new(chain, server_name.to_string());
    let state = Arc::clone(&node.state);
    let port = options.port;
    let socket_location = node.socket_location.clone();

    // Registers the name so the next new_server_name() doesn't return it again
    add_name_to_running_servers(server_name.clone());

    thread::spawn(move || {
        node.run_with(options);
    });

    // Waits for the node to be listening, otherwise a kill_node right after this would find no
    // socket and leave the node running
    let deadline =
        std::time::Instant::now() + std::time::Duration::from_secs(5);
    while (!socket_location.exists()
        || std::net::TcpStream::connect(("127.0.0.1", port)).is_err())
        && std::time::Instant::now() < deadline
    {
        thread::sleep(std::time::Duration::from_millis(10));
    }

    (server_name, state)
}

pub fn run_server(server_name: String) {
    run_server_with_options(server_name, RunOptions::default())
}

pub fn run_server_with_options(server_name: String, options: RunOptions) {
    let (mut node, _) = node::Node::new(Chain::new(vec![]), server_name);
    node.run_with(options);
}

/// `extra_args` are passed along to the `start` command of the new process
pub fn run_server_new_process(server_name: String, extra_args: Vec<String>) {
    #[allow(clippy::zombie_processes)]
    let child = Command::new(std::env::current_exe().unwrap())
        .arg("start")
        .arg("--blocking")
        .arg("--name")
        .arg(&server_name)
        .args(extra_args)
        .stdout(Stdio::null())
        .stdin(Stdio::null())
        .spawn()
        .expect("Failed to start server process");
    println!("Spawned process with pid {}", child.id());
}

/// Sends the kill signal to the server
pub fn kill_node(node: String) -> CleytoResult<()> {
    let config = ConfigPaths::get();
    let socket_path =
        PathBuf::from(format!("{}/{}.sock:", config.sockets_dir, node));

    println!("Socket exists? {}", socket_path.exists());
    if !socket_path.exists() {
        return Ok(());
    }

    let mut stream = match UnixStream::connect(socket_path.clone()) {
        Ok(s) => s,
        Err(e) => {
            if e.kind() == std::io::ErrorKind::ConnectionRefused {
                let _ = std::fs::remove_file(socket_path);
                println!("Deleted empty socket file");
                return Ok(());
            }

            return Err(CleytonError::KillServerError(e.to_string()));
        }
    };

    stream
        .write_all("kill".as_bytes())
        .expect("Error writing kill signal");

    println!("Killed node {}", node);

    // The node also removes its socket when it shuts down, so it may already be gone
    match std::fs::remove_file(socket_path) {
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(CleytonError::KillServerError(e.to_string())),
    }
    remove_name_from_running_servers(node);

    Ok(())
}

pub fn kill_all_nodes() {
    for server in SERVERS_NAMES_LIST {
        // I don't care if it fails
        let _ = kill_node(server.to_string());
    }
}
