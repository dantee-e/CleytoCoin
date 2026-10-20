//! Discovery server: a well known address where nodes register themselves and get the
//! addresses of the other nodes. Nodes register again periodically (heartbeat), and the ones
//! that stop doing so are dropped, so the list only has nodes that are alive.

use std::collections::HashMap;
use std::io::{BufReader, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use crate::error_handling::CleytoResult;
use crate::node::resolve_requests::messages::send::post;
use crate::node::resolve_requests::methods::Method;
use crate::node::{ConnectedNodeInfo, Node};

/// A node that didn't register again in this time is considered offline
pub const NODE_TTL: Duration = Duration::from_secs(10);

pub const DEFAULT_DISCOVERY_PORT: u16 = 9400;

#[derive(Default)]
struct Registry {
    nodes: HashMap<ConnectedNodeInfo, Instant>,
}

impl Registry {
    fn register(&mut self, node: ConnectedNodeInfo) {
        // A node restarting on the same address gets a new key, the old entry is replaced
        self.nodes.retain(|known, _| known.address != node.address);
        self.nodes.insert(node, Instant::now());
    }

    fn alive(&mut self) -> Vec<ConnectedNodeInfo> {
        self.nodes.retain(|_, seen| seen.elapsed() < NODE_TTL);
        self.nodes.keys().cloned().collect()
    }
}

fn respond(stream: &mut TcpStream, status: &str, body: &str) {
    let response = format!(
        "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(response.as_bytes());
}

fn handle(mut stream: TcpStream, registry: &mut Registry) {
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let mut reader = BufReader::new(stream.try_clone().unwrap());

    let request = match Node::parse_http_request(&mut reader) {
        Ok(request) => request,
        Err(_) => return respond(&mut stream, "400 Bad Request", "{}"),
    };

    match request.get_method() {
        Method::POST(data) if data.path.to_str() == Some("/register") => {
            let node: Option<ConnectedNodeInfo> = data
                .body
                .as_ref()
                .and_then(|body| serde_json::from_str(body).ok());
            match node {
                Some(node) => {
                    registry.register(node);
                    let nodes =
                        serde_json::to_string(&registry.alive()).unwrap();
                    respond(&mut stream, "200 OK", &nodes)
                }
                None => respond(&mut stream, "400 Bad Request", "{}"),
            }
        }
        Method::GET(data) if data.path.to_str() == Some("/nodes") => {
            let nodes = serde_json::to_string(&registry.alive()).unwrap();
            respond(&mut stream, "200 OK", &nodes)
        }
        _ => respond(&mut stream, "404 Not Found", "{}"),
    }
}

/// Runs the discovery server on `port` until `stop` is set. Requests are tiny, so they are
/// answered one at a time.
pub fn run_discovery_server(
    port: u16,
    stop: Arc<AtomicBool>,
) -> CleytoResult<()> {
    let listener = TcpListener::bind(format!("127.0.0.1:{port}"))?;
    listener.set_nonblocking(true)?;
    let mut registry = Registry::default();

    while !stop.load(Ordering::Relaxed) {
        match listener.accept() {
            Ok((stream, _)) => handle(stream, &mut registry),
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(20))
            }
            Err(e) => eprintln!("Discovery server error: {e}"),
        }
    }
    Ok(())
}

/// Starts the discovery server in a thread. Setting the returned flag stops it.
pub fn run_discovery_server_thread(port: u16) -> Arc<AtomicBool> {
    let stop = Arc::new(AtomicBool::new(false));
    let stop_clone = Arc::clone(&stop);
    thread::spawn(move || run_discovery_server(port, stop_clone));
    // Gives it time to bind before nodes try to register
    let deadline = Instant::now() + Duration::from_secs(2);
    while TcpStream::connect(("127.0.0.1", port)).is_err()
        && Instant::now() < deadline
    {
        thread::sleep(Duration::from_millis(10));
    }
    stop
}

/// Registers `node` on the discovery server, returns the nodes alive (including `node`)
pub fn register(
    discovery: SocketAddr,
    node: &ConnectedNodeInfo,
) -> CleytoResult<Vec<ConnectedNodeInfo>> {
    let body = serde_json::to_string(node)?;
    let response =
        async_std::task::block_on(post(discovery, "/register", &body))?;
    Ok(serde_json::from_str(&response)?)
}
