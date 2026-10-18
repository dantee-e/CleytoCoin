use cleyto_coin::node::{Node, NodeState, Stream};

use std::io::{Read, Write};
use std::sync::{Arc, Mutex};

pub struct MockStream {
    pub read_data: Vec<u8>,
    /// Shared, so the response can be read after the node consumes the stream
    pub write_data: Arc<Mutex<Vec<u8>>>,
}

impl Read for MockStream {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let len = std::cmp::min(self.read_data.len(), buf.len());
        buf[..len].copy_from_slice(&self.read_data[..len]);
        self.read_data.drain(..len);
        Ok(len)
    }
}

impl Write for MockStream {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.write_data.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Stream for MockStream {}

impl Unpin for MockStream {}

/// What the node did with a request: the log result of `Node::handle_connection` and the raw
/// HTTP response it wrote
pub struct MockResponse {
    pub result: Result<Option<String>, Option<String>>,
    pub raw: String,
}

impl MockResponse {
    pub fn status(&self) -> u16 {
        self.raw
            .split(' ')
            .nth(1)
            .and_then(|status| status.parse().ok())
            .unwrap_or(0)
    }

    pub fn body(&self) -> &str {
        self.raw
            .split_once("\r\n\r\n")
            .map(|(_, body)| body)
            .unwrap_or_default()
    }
}

fn send_data_with_response(
    input_bytes: &[u8],
    state: Arc<Mutex<NodeState>>,
) -> MockResponse {
    let written = Arc::new(Mutex::new(Vec::new()));
    let stream = MockStream {
        read_data: input_bytes.to_vec(),
        write_data: Arc::clone(&written),
    };

    let result = Node::handle_connection(state, Box::new(stream));
    let raw = String::from_utf8_lossy(&written.lock().unwrap()).to_string();
    MockResponse { result, raw }
}

/// This is for raw data. If you want a more organized function, use
/// request(&str, &str, Option<&str>, NodeState).
pub async fn send_data(
    input_bytes: &[u8],
    state: Arc<Mutex<NodeState>>,
) -> Result<Option<String>, Option<String>> {
    send_data_with_response(input_bytes, state).result
}

fn raw_request(method: &str, path: &str, body: Option<&str>) -> Vec<u8> {
    match body {
            Some(b) => format!(
                "{method} {path} HTTP/1.1\r\nhost: localhost\r\ncontent-length: {}\r\n\r\n{}",
                b.len(),
                b
            )
            .into_bytes(),
            None => format!("{method} {path} HTTP/1.1\r\nhost: localhost\r\n\r\n").into_bytes(),
        }
}

pub async fn request(
    method: &str,
    path: &str,
    body: Option<&str>,
    state: Arc<Mutex<NodeState>>,
) -> Result<Option<String>, Option<String>> {
    send_data(&raw_request(method, path, body), state).await
}

/// Same as `request`, also returning the response the node wrote
pub fn request_with_response(
    method: &str,
    path: &str,
    body: Option<&str>,
    state: Arc<Mutex<NodeState>>,
) -> MockResponse {
    send_data_with_response(&raw_request(method, path, body), state)
}
