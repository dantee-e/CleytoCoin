use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use cleyto_coin::discovery::run_discovery_server;
use structopt::StructOpt;

/// Discovery server: nodes register here and get the addresses of the other nodes
#[derive(Debug, StructOpt)]
#[structopt(name = "cleyto-coin-discovery")]
struct Args {
    #[structopt(long, default_value = "9400")]
    port: u16,
}

fn main() {
    let args = Args::from_args();
    println!("Discovery server listening on 127.0.0.1:{}", args.port);
    run_discovery_server(args.port, Arc::new(AtomicBool::new(false)))
        .expect("Discovery server failed");
}
