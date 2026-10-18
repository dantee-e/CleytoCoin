# CleytoCoin

## Table of Contents

- [About](#about)
- [Features](#features)
- [Getting Started](#getting-started)
  - [Prerequisites](#prerequisites)
  - [Installation](#installation)
- [Usage](#usage)
- [Testing](#testing)
- [Contributing](#contributing)

# CleytoCoin is still under development, so some of the features listed underneath aren't yet functional. Those are marked with [Under development]

We appreciate the interest and are working towards making CleytoCoin a functional and reliable cryptocurrency, but currently it's still in it's early development stages.
Feel free to give suggestions in the meantime of what you'd like to see implemented in our project!

## About

**CleytoCoin** is a cryptocurrency built using the Rust programming language. This project aims to create a decentralized cryptocurrency to facilitate peer-to-peer transactions.

## Getting Started

Follow these instructions to get your local instance of a **CleytoCoin** node up and running.

### Prerequisites

Ensure you have the following dependencies installed on your machine:

- **Rust**: [Install Rust](https://www.rust-lang.org/tools/install)
- **Cargo**: Cargo is included with Rust, and will be automatically installed when you install Rust.

### Installation

Clone this repository to your local machine:

```bash
git clone https://github.com/dantee-e/CleytoCoin.git
cd CleytoCoin
```

To build and install the project:

```bash
cargo build --release
```

This will compile the project and generate an optimized binary in the `target/release` directory.

# How to use the binaries

Thanks to the [StructOpt](https://crates.io/crates/structopt) crate, whenever you feel in doubt about one of the features of **CleytoCoin**, you can use the flag --help of the CLI tool to see flags and arguments for said feature.

## Node Usage

### Starting the node

To start the cryptocurrency node, use the following command:

```bash
cargo run --bin node start
```

With the option of running the GUI:

```bash
cargo run --bin node start --gui
```

The server with the GUI will block the terminal, while just running the start creates a new process, which has to be killed afterwards using the [kill command](#killing-the-node)


The node will start and connect to the network. See [Running a network](#running-a-network) for the options to mine and to find other nodes.

### Killing the node

To kill the node, we follow the same pattern as before:

```bash
cargo run --bin node kill
```

## Wallet Usage

The `cleyto-coin-wallet` CLI has two main commands: `generate` (to create a wallet) and `send` (to send transactions).

### Generating a wallet
Generates a new keypair (private and public keys) for your wallet.

```bash
cargo run --bin cleyto-coin-wallet generate \
    --private-key-file <private-key-file> \
    --public-key-file <public-key-file> \
    [-p <password>]
vbnet
```
---

### Options

| Option | Description | Default |
|--------|-------------|---------|
| `--private-key-file` | Path where the generated private key will be stored | `./private.pem` |
| `--public-key-file`  | Path where the generated public key will be stored  | `./public.pem` |
| `-p, --password`     | Optional password to encrypt your private key | none |




### Sending a transaction

To send a transaction, you can use the same binary, but with the `send` subcommand

```bash
cargo run --bin cleyto-coin-wallet send \
    --recipient-key <recipient_public_key> \
    --sender-key <your_private_key> \
    --amount <amount> \
    [-p <password>]
```
Or, using key files:
```bash
cargo run --bin cleyto-coin-wallet send \
    --recipient-key-file <recipient_key_file> \
    --sender-key-file <your_private_key_file> \
    --amount <amount> \
    [-p <password>]
```

### Running a network

Nodes find each other through a discovery server:

```bash
cargo run --release --bin discovery -- --port 9400
```

Then start each node on its own port. `--mine` makes it mine, and `--key-file` sets the key that
receives its mining rewards (a PEM without password, e.g. one created with `generate`):

```bash
cargo run --release --bin node start --blocking --port 9473 --mine \
    --discovery 127.0.0.1:9400 --key-file ./keys/miner.pem
```

Blocks are validated before being added (proof of work, merkle root, coinbase, transactions) and
chain conflicts are resolved with the longest chain rule. `GET /status` shows the height, the
peers and the number of eligible nodes (active nodes that mined blocks of the current chain).

## Offline payments

Once there are `MIN_NODES_FOR_CAR` (3) eligible nodes, they run a distributed key generation
(FROST, Ed25519) creating the network's signing key (CAR), which no node has entirely: a threshold
of them must cooperate to sign. Its verifying key (CVR) is published on the chain. When the set of
eligible nodes changes, a new DKG creates a new epoch of the key.

Offline wallets are a simulated TEE (holding the offline key, the counter θ and the coins) plus a
local blockchain signed by the TEE. The messages between two wallets are exchanged as files:

```bash
W="cargo run --release --bin cleyto_coin_wallet -- offline"

$W --dir alice init
# Deposits 3000 of an online wallet to alice. The coins are frozen on the network, and after
# DEPOSIT_CONFIRMATIONS blocks the nodes holding the CAR sign the authorization.
$W --dir alice deposit --sender-key-file ./keys/miner.pem --amount 3000
$W --dir alice import              # once authorized

# Offline payment: bob asks, alice pays, bob answers, alice finishes
$W --dir bob init
$W --dir bob request --amount 1200 --out request.json
$W --dir alice pay --request request.json --out offer.json
$W --dir bob accept --offer offer.json --out response.json
$W --dir alice finish --response response.json

# Back online: the network checks bob's local chain, settles the payments in it and releases
# his coins, which can then be moved to an online wallet
$W --dir bob resync
$W --dir bob withdraw --to-key-file ./keys/bob_online.pub
```

`$W --dir <wallet> info` shows a wallet's ovk, balance and θ.

## Testing

To run the tests for the project, use the following command:

```bash
cargo test
```

This will run all unit tests, integration tests, and any other tests defined in this project.
If you wish to run with output run:

```bash
cargo test -- --nocapture
```

## Contributing

We welcome contributions to the CleytoCoin project. If you have an idea or find a bug, please feel free to submit an issue or a pull request.

1. Fork the repository
2. Create a new branch (`git checkout -b feature/feature-name`)
3. Make your changes
4. Commit your changes (`git commit -m 'Add feature'`)
5. Push to your forked repository (`git push origin feature/feature-name`)
6. Open a Pull Request
