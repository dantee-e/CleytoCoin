use cleyto_coin::chain::transaction::Transaction;
use cleyto_coin::chain::utxo::PublicKey;
use cleyto_coin::chain::wallet::WalletPK;
use cleyto_coin::error_handling::{CleytoResult, CleytonError};
use cleyto_coin::offline::wallet::OfflineWallet;
use cleyto_coin::{
    fetch_deposit_authorization, fetch_network_keys, fetch_utxos, generate,
    send, send_transaction_to, submit_resync, DEFAULT_NODE_URL,
};
use openssl::pkey::PKey;
use serde::{de::DeserializeOwned, Serialize};
use std::path::{Path, PathBuf};
use structopt::StructOpt;

/// Offline wallet operations. The messages between two offline wallets (request, offer,
/// response) are exchanged as files, standing for the secure channel between them.
#[derive(Debug, StructOpt)]
enum OfflineArgs {
    /// Creates an offline wallet (its TEE generates the key pair osk/ovk)
    Init,
    /// Shows the wallet's ovk, offline balance and counter θ
    Info,
    /// Deposits coins of an online wallet to this offline wallet
    Deposit {
        #[structopt(long, parse(from_os_str))]
        sender_key_file: PathBuf,
        #[structopt(long, short)]
        password: Option<String>,
        #[structopt(long, short)]
        amount: u64,
    },
    /// Imports the deposits the network already authorized
    Import,
    /// Receiver: creates a payment request (with the nonce δ)
    Request {
        #[structopt(long, short)]
        amount: u64,
        #[structopt(long, parse(from_os_str))]
        out: PathBuf,
    },
    /// Sender: pays a request, writing the offer for the receiver
    Pay {
        #[structopt(long, parse(from_os_str))]
        request: PathBuf,
        #[structopt(long, parse(from_os_str))]
        out: PathBuf,
    },
    /// Receiver: checks an offer and writes the answer (M_sucesso or M_erro)
    Accept {
        #[structopt(long, parse(from_os_str))]
        offer: PathBuf,
        #[structopt(long, parse(from_os_str))]
        out: PathBuf,
    },
    /// Sender: gives the receiver's answer to the TEE
    Finish {
        #[structopt(long, parse(from_os_str))]
        response: PathBuf,
    },
    /// Submits the local chain to the network
    Resync,
    /// Moves the coins released by the network to an online wallet
    Withdraw {
        #[structopt(long, parse(from_os_str))]
        to_key_file: PathBuf,
    },
}

/// CLI for key management and transactions
#[derive(Debug, StructOpt)]
#[structopt(name = "cleyto-coin-wallet")]
enum Args {
    /// Generate a new keypair
    Generate {
        /// Where to store the generated private key
        #[structopt(long, parse(from_os_str), default_value = "./private.pem")]
        private_key_file: PathBuf,

        /// Where to store the generated public key
        #[structopt(long, parse(from_os_str), default_value = "./public.pem")]
        public_key_file: PathBuf,

        #[structopt(long, short)]
        password: Option<String>,
    },

    /// Send a transaction
    Send {
        /// Recipient’s public key as a string
        #[structopt(
            long = "recipient-key",
            required_unless = "recipient-key-file"
        )]
        recipient_key: Option<String>,

        /// Recipient’s public key from a file
        #[structopt(
            long = "recipient-key-file",
            parse(from_os_str),
            required_unless = "recipient-key"
        )]
        recipient_key_file: Option<PathBuf>,

        /// Sender’s private key as a string
        #[structopt(
            long = "sender-key",
            short = "sk",
            required_unless = "sender-key-file"
        )]
        sender_key: Option<String>,

        /// Sender’s private key from a file
        #[structopt(
            long = "sender-key-file",
            parse(from_os_str),
            required_unless = "sender-key"
        )]
        sender_key_file: Option<PathBuf>,

        /// Password used to encode the private key
        #[structopt(long, short)]
        password: Option<String>,

        /// Transaction amount
        #[structopt(long, short)]
        amount: u64,

        /// Node the transaction is sent to
        #[structopt(long, default_value = DEFAULT_NODE_URL)]
        node: String,
    },

    /// Offline wallet
    Offline {
        /// Directory of the offline wallet
        #[structopt(
            long,
            parse(from_os_str),
            default_value = "./offline_wallet"
        )]
        dir: PathBuf,

        /// Node used for the online operations
        #[structopt(long, default_value = DEFAULT_NODE_URL)]
        node: String,

        #[structopt(subcommand)]
        command: OfflineArgs,
    },
}

const PENDING_DEPOSITS_FILE: &str = "pending_deposits.json";

fn read_json<T: DeserializeOwned>(path: &Path) -> CleytoResult<T> {
    Ok(serde_json::from_slice(&std::fs::read(path)?)?)
}

fn write_json<T: Serialize>(path: &Path, value: &T) -> CleytoResult<()> {
    Ok(std::fs::write(path, serde_json::to_vec_pretty(value)?)?)
}

fn read_private_key(
    path: &Path,
    password: &Option<String>,
) -> CleytoResult<WalletPK> {
    let pem = std::fs::read(path)?;
    let key = match password {
        Some(password) => {
            PKey::private_key_from_pem_passphrase(&pem, password.as_bytes())?
        }
        None => PKey::private_key_from_pem(&pem)?,
    };
    Ok(WalletPK::from(key))
}

async fn offline(
    dir: &Path,
    node: &str,
    command: OfflineArgs,
) -> CleytoResult<()> {
    if let OfflineArgs::Init = command {
        if dir.exists() {
            return Err(CleytonError::OfflineError(format!(
                "{} already exists",
                dir.display()
            )));
        }
        let mut wallet = OfflineWallet::new();
        wallet.trust_network_keys(
            fetch_network_keys(node).await.unwrap_or_default(),
        );
        wallet.save(dir)?;
        println!("Offline wallet created in {}", dir.display());
        println!("{}", String::from_utf8_lossy(&wallet.ovk().to_pem()?));
        return Ok(());
    }

    let mut wallet = OfflineWallet::load(dir)?;
    let pending_path = dir.join(PENDING_DEPOSITS_FILE);
    let mut pending: Vec<Transaction> =
        read_json(&pending_path).unwrap_or_default();

    match command {
        OfflineArgs::Init => unreachable!(),
        OfflineArgs::Info => {
            println!(
                "ovk:\n{}",
                String::from_utf8_lossy(&wallet.ovk().to_pem()?)
            );
            println!("Offline balance: {}", wallet.balance());
            println!("θ: {}", wallet.tee().theta());
            println!("Deposits waiting for authorization: {}", pending.len());
            println!(
                "Released by resynchronizations: {}",
                wallet
                    .tee()
                    .ledger()
                    .released
                    .values()
                    .map(|u| u.output.value)
                    .sum::<u64>()
            );
        }
        OfflineArgs::Deposit {
            sender_key_file,
            password,
            amount,
        } => {
            let key = read_private_key(&sender_key_file, &password)?;
            let mut online = key.public_wallet();
            online.add_utxos(fetch_utxos(node, &online.to_public_key()).await?);
            let coins = online
                .get_utxos(amount)
                .map_err(|e| CleytonError::OfflineError(e.to_string()))?;
            let deposit = wallet.deposit_transaction(&key, &coins, amount)?;
            send_transaction_to(node, deposit.clone()).await?;
            println!(
                "Deposit {} sent, import it once the network authorizes it",
                hex::encode(deposit.txid())
            );
            pending.push(deposit);
        }
        OfflineArgs::Import => {
            wallet.trust_network_keys(fetch_network_keys(node).await?);
            let mut still_pending = Vec::new();
            for deposit in pending.drain(..) {
                match fetch_deposit_authorization(node, deposit.txid()).await? {
                    Some(authorization) => {
                        wallet.import_deposit(deposit, authorization)?;
                        println!("Deposit imported");
                    }
                    None => still_pending.push(deposit),
                }
            }
            pending = still_pending;
            println!(
                "Offline balance: {} ({} deposits still waiting)",
                wallet.balance(),
                pending.len()
            );
        }
        OfflineArgs::Request { amount, out } => {
            write_json(&out, &wallet.request_payment(amount))?;
            println!("Request written to {}", out.display());
        }
        OfflineArgs::Pay { request, out } => {
            let offer = wallet.pay(&read_json(&request)?)?;
            write_json(&out, &offer)?;
            println!(
                "Offer written to {}, the coins stay frozen until the answer",
                out.display()
            );
        }
        OfflineArgs::Accept { offer, out } => {
            let response = wallet.receive(read_json(&offer)?)?;
            println!("Result: {:?}", response.result);
            write_json(&out, &response)?;
        }
        OfflineArgs::Finish { response } => {
            wallet.finish_payment(read_json(&response)?)?;
            println!("Offline balance: {}", wallet.balance());
        }
        OfflineArgs::Resync => {
            let record = wallet.resync_record()?;
            submit_resync(node, record).await?;
            println!("Local chain submitted, the coins are released once it is mined");
        }
        OfflineArgs::Withdraw { to_key_file } => {
            let to = PublicKey::from_pem(&std::fs::read(to_key_file)?)?;
            send_transaction_to(node, wallet.withdraw(to)?).await?;
            println!("Withdrawal sent");
        }
    }

    wallet.save(dir)?;
    write_json(&pending_path, &pending)?;
    Ok(())
}

#[tokio::main]
async fn main() {
    let args = Args::from_args();
    match args {
        Args::Generate {
            private_key_file,
            public_key_file,
            password,
        } => generate(&private_key_file, &public_key_file, &password),
        Args::Send {
            recipient_key,
            recipient_key_file,
            sender_key,
            sender_key_file,
            password,
            amount,
            node,
        } => {
            match send(
                &node,
                recipient_key,
                recipient_key_file,
                sender_key,
                sender_key_file,
                password,
                amount,
            )
            .await
            {
                Ok(_) => {}
                Err(e) => {
                    println!("Error {:?} when sending transaction to server", e)
                }
            }
        }
        Args::Offline { dir, node, command } => {
            if let Err(e) = offline(&dir, &node, command).await {
                println!("Error: {e}");
                std::process::exit(1);
            }
        }
    }
}
