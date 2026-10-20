use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::Duration;

use cleyto_coin::{
    add_name_to_running_servers, kill_all_nodes, kill_node, new_server_name,
    node::RunOptions, run_server_new_process, run_server_with_gui_and_options,
    run_server_with_options,
};
use structopt::StructOpt;

#[derive(Debug, StructOpt)]
#[structopt(name = "cleyto-coin-wallet")]
enum Args {
    /// Kills the running server
    Kill {
        /// Name of the server to be killed
        node: Option<String>,

        /// Kills all servers
        #[structopt(long, conflicts_with = "node")]
        all: bool,
    },

    /// Start the server. The flag --gui defines if headless or not
    Start {
        #[structopt(long)]
        gui: bool,

        #[structopt(long)]
        blocking: bool,

        #[structopt(long)]
        name: Option<String>,

        /// Port the node listens on
        #[structopt(long, default_value = "9473")]
        port: u16,

        /// Mine blocks
        #[structopt(long)]
        mine: bool,

        /// Minimum time between two blocks mined by this node, in milliseconds
        #[structopt(long, default_value = "1000")]
        min_block_interval_ms: u64,

        /// Address of the discovery server, e.g. 127.0.0.1:9400
        #[structopt(long)]
        discovery: Option<SocketAddr>,

        /// Private key (PEM without password) used as the node's identity, it receives the
        /// rewards of the mined blocks
        #[structopt(long, parse(from_os_str))]
        key_file: Option<PathBuf>,
    },
}

fn main() {
    let args = Args::from_args();

    match args {
        Args::Kill { node, all } => {
            if all {
                kill_all_nodes();
            } else {
                let node =
                    node.expect("Provide a node name or use the --all flag");
                kill_node(node).expect("Couldn't kill node");
            }
        }
        Args::Start {
            gui,
            blocking,
            name,
            port,
            mine,
            min_block_interval_ms,
            discovery,
            key_file,
        } => {
            let server_name = if let Some(name) = name {
                name
            } else {
                new_server_name()
            };
            println!("Starting server: {}", server_name);
            add_name_to_running_servers(server_name.clone());

            let options = RunOptions {
                port,
                mine,
                min_block_interval: Duration::from_millis(
                    min_block_interval_ms,
                ),
                discovery,
                key_file: key_file.clone(),
            };

            if gui {
                run_server_with_gui_and_options(server_name.clone(), options)
                    .unwrap();
            } else if blocking {
                run_server_with_options(server_name.clone(), options);
            } else {
                // The new process gets the same options
                let mut extra_args = vec![
                    "--port".to_string(),
                    port.to_string(),
                    "--min-block-interval-ms".to_string(),
                    min_block_interval_ms.to_string(),
                ];
                if mine {
                    extra_args.push("--mine".to_string());
                }
                if let Some(discovery) = discovery {
                    extra_args.push("--discovery".to_string());
                    extra_args.push(discovery.to_string());
                }
                if let Some(key_file) = key_file {
                    extra_args.push("--key-file".to_string());
                    extra_args.push(key_file.to_string_lossy().to_string());
                }
                run_server_new_process(server_name.clone(), extra_args);
            }
        }
    }
}
