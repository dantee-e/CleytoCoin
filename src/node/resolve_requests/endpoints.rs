use super::super::LOG_LEVEL;
use super::errors::HTTPResponseError;
use super::helpers::{
    method_not_allowed, path_not_found, return_html, return_image, return_json,
    GETFunc, HTTPResult, Handler, POSTFunc,
};
use super::messages::process::{
    check_block_by_block_header, check_transaction_by_transaction_header,
    process_get_data_block, process_get_data_transaction, process_new_block,
};
use super::messages::{GetDataMessage, Message};
use super::methods::{
    Content, GETData, HTTPRequest, HTTPResponse, ImageType, Method, POSTData,
};
use crate::chain::transaction::Transaction;
use crate::node::dtss;
use crate::node::resolve_requests::messages::process::{
    process_new_node, process_new_transaction,
};
use crate::node::resolve_requests::messages::send::send_message;
use crate::node::NodeState;

use chrono::Utc;
use core::panic;
use serde_json::json;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::thread;

// pub type POSTFunc = fn(&POSTData, Arc<Mutex<NodeState>>) -> HTTPResult;
// pub type GETFunc = fn(&GETData, Arc<Mutex<NodeState>>) -> HTTPResult;

pub fn index(_: &GETData, _: Arc<Mutex<NodeState>>) -> HTTPResult {
    return_html("index.html")
}

// pub fn send_message(message: Message) -> CleytoResult<()> {}

pub fn get_transaction_pool(
    _: &GETData,
    state: Arc<Mutex<NodeState>>,
) -> HTTPResult {
    let transaction_pool: Vec<Transaction> =
        state.lock().unwrap().transactions_pool.clone();
    let response = serde_json::to_value(transaction_pool).unwrap();
    Ok(HTTPResponse::OK(Some(Content::JSON(response))))
}

pub fn favicon(_: &GETData, _: Arc<Mutex<NodeState>>) -> HTTPResult {
    return_image("fav.ico", ImageType::ICO)
}

pub fn status(_: &GETData, state: Arc<Mutex<NodeState>>) -> HTTPResult {
    let state = match state.lock() {
        Ok(guard) => guard,
        Err(_) => {
            panic!("Mutex lock was poisoned in function status on endpoints")
        }
    };

    return_json(json!({
        "status": state.status,
        "blockHeight": state.chain.get_last_index(),
        "lastHash": state.chain.get_last_hash(),
        "peers": state.connected_nodes.len(),
        "eligibleNodes": state.eligible_nodes().len(),
        "transactionsInPool": state.transactions_pool.len(),
        "timestamp": Utc::now()
    }))
}

/// Users submit their transactions, serialized to JSON, here
pub fn submit_transaction(
    data: &POSTData,
    state: Arc<Mutex<NodeState>>,
) -> HTTPResult {
    let body = data
        .body
        .clone()
        .ok_or(HTTPResponseError::InvalidBody(None))?;
    let transaction: Transaction =
        serde_json::from_str(&body).map_err(|e| {
            HTTPResponseError::InvalidBody(Some(format!(
                "Invalid transaction: {e}"
            )))
        })?;
    process_new_transaction(transaction, None, state)
}

pub fn messages(data: &POSTData, state: Arc<Mutex<NodeState>>) -> HTTPResult {
    let body = data.body.clone().unwrap();
    let message: Message = serde_json::from_str(&body)
        .map_err(|_| HTTPResponseError::InvalidBody(None))?;

    match message {
        Message::CheckBlock(block_header) => {
            let chain = &state.lock().unwrap().chain;
            check_block_by_block_header(block_header, chain)
        }
        Message::Block(block) => {
            // TODO eventually add the source
            process_new_block(block, None, state)
        }
        Message::GetChain => {
            let blocks = state.lock().unwrap().chain.blocks.clone();
            return_json(serde_json::to_value(blocks).unwrap())
        }
        Message::Ping => Ok(HTTPResponse::OK(None)),
        Message::GetUtxos(owner) => {
            let utxos = state.lock().unwrap().chain.utxos_owned_by(&owner);
            return_json(serde_json::to_value(utxos).unwrap())
        }
        Message::Dtss(message) => {
            let result = state.lock().unwrap().handle_dtss(message);
            let (answer, outgoing) = result.map_err(|e| {
                HTTPResponseError::BadRequest(Some(e.to_string()))
            })?;
            thread::spawn(move || dtss::deliver(outgoing));
            match answer {
                Some(answer) => {
                    return_json(serde_json::to_value(answer).unwrap())
                }
                None => Ok(HTTPResponse::OK(None)),
            }
        }
        Message::NetworkKey(record) => {
            let added = state
                .lock()
                .unwrap()
                .add_pending_network_key(record.clone());
            if added {
                relay(state, Message::NetworkKey(record));
            }
            Ok(HTTPResponse::OK(None))
        }
        Message::DepositAuthorization(authorization) => {
            let added = state
                .lock()
                .unwrap()
                .add_pending_authorization(authorization.clone());
            if added {
                relay(state, Message::DepositAuthorization(authorization));
            }
            Ok(HTTPResponse::OK(None))
        }
        Message::Resync(record) => {
            let added = state
                .lock()
                .unwrap()
                .add_pending_resync(record.clone())
                .map_err(|e| {
                    HTTPResponseError::BadRequest(Some(e.to_string()))
                })?;
            if added {
                relay(state, Message::Resync(record));
            }
            Ok(HTTPResponse::OK(None))
        }
        Message::GetDepositAuthorization(txid) => {
            let state = state.lock().unwrap();
            match state.chain.offline.authorizations.get(&txid) {
                Some(authorization) => {
                    return_json(serde_json::to_value(authorization).unwrap())
                }
                None => Err(HTTPResponseError::ResourceNotFound(Some(
                    "The deposit was not authorized yet".to_string(),
                ))),
            }
        }
        Message::GetNetworkKeys => {
            let keys = state.lock().unwrap().chain.offline.network_keys.clone();
            return_json(serde_json::to_value(keys).unwrap())
        }
        Message::NewNode(new_node_message) => {
            process_new_node(new_node_message, state)
        }
        // The CAR is redistributed by the DTSS messages, this one is kept for compatibility
        Message::KeyRefresh => Ok(HTTPResponse::OK(None)),
        Message::CheckTransaction(transaction_header) => {
            let transaction_pool = &state.lock().unwrap().transactions_pool;
            check_transaction_by_transaction_header(
                transaction_header,
                transaction_pool,
            )
        }
        Message::GetData(get_data_message) => match get_data_message {
            GetDataMessage::Block(block_header) => {
                let chain = &state.lock().unwrap().chain;
                process_get_data_block(block_header, chain)
            }
            GetDataMessage::Transaction(transaction_header) => {
                let transaction_pool = &state.lock().unwrap().transactions_pool;
                process_get_data_transaction(
                    transaction_header,
                    transaction_pool,
                )
            }
        },
        Message::Transaction(transaction) => {
            // TODO eventually add the source
            process_new_transaction(transaction, None, state)
        }
    }
}

/// Sends the message to every connected node in the background
fn relay(state: Arc<Mutex<NodeState>>, message: Message) {
    thread::spawn(move || {
        let connected = state.lock().unwrap().connected_nodes.clone();
        send_message(&message, &connected, None);
    });
}

pub fn resolve_endpoint(
    state: Arc<Mutex<NodeState>>,
    mut request: HTTPRequest,
) -> Result<Option<String>, Option<String>> {
    /*
    TODO: This creates the endpoints var every time the resolve_endpoints function runs,
    which is inefficient. We should move the creation of the endpoints var to the
    initialization of the program, and pass it around as a parameter to the functions that
    need it
    */

    fn curry_add_endpoint<'a, 'b>(
        endpoints: &'b mut HashMap<&'a str, HashMap<&'a str, Box<dyn Handler>>>,
    ) -> impl FnMut(&'a str, Option<GETFunc>, Option<POSTFunc>) + 'b {
        |path: &'a str, get: Option<GETFunc>, post: Option<POSTFunc>| {
            let mut methods: HashMap<&'a str, Box<dyn Handler>> =
                HashMap::new();
            if let Some(get) = get {
                methods.insert("GET", Box::new(get) as Box<dyn Handler>);
            }
            if let Some(post) = post {
                methods.insert("POST", Box::new(post) as Box<dyn Handler>);
            }

            endpoints.insert(path, methods);
        }
    }
    fn initialize_endpoints<'a>(
    ) -> HashMap<&'a str, HashMap<&'a str, Box<dyn Handler>>> {
        let mut endpoints: HashMap<&str, HashMap<&str, Box<dyn Handler>>> =
            HashMap::new();
        {
            let mut add_endpoints = curry_add_endpoint(&mut endpoints);
            add_endpoints("/", Some(index), None);
            add_endpoints("/favicon.ico", Some(favicon), None);
            add_endpoints("/status", Some(status), None);
            add_endpoints(
                "/get-transaction-pool",
                Some(get_transaction_pool),
                None,
            );
            add_endpoints("/messages", None, Some(messages));
            add_endpoints(
                "/submit-transaction",
                None,
                Some(submit_transaction),
            );
        }
        endpoints
    }

    let endpoints = initialize_endpoints();

    let (path, method) = match request.get_method() {
        Method::GET(data) => (data.path.clone(), "GET"),
        Method::POST(data) => (data.path.clone(), "POST"),
    };

    let r = match endpoints.get(path.to_str().unwrap()) {
        Some(methods) => match methods.get(method) {
            Some(handler) => handler.call(&request, state),
            None => method_not_allowed(Some(path.to_str().unwrap())),
        },
        None => path_not_found(Some(path.to_str().unwrap())),
    };

    match r {
        Ok(value) => {
            request.response(value);
            let path = path.to_str().unwrap();
            // I don't give a single fuck about favicon
            if path == "/favicon.ico" || LOG_LEVEL < 2 {
                return Ok(None);
            }
            Ok(Some(format!(
                "Request {} to path {} was successful",
                method, path
            )))
        }
        Err(e) => match e {
            HTTPResponseError::InvalidMethod(log) => {
                request.response(HTTPResponse::InvalidMethod);
                Err(log)
            }
            HTTPResponseError::InvalidPath(log) => {
                request.response(HTTPResponse::BadRequest);
                Err(log)
            }
            HTTPResponseError::InvalidBody(log) => {
                request.response(HTTPResponse::BadRequest);
                Err(log)
            }
            HTTPResponseError::InternalServerError(log) => {
                request.response(HTTPResponse::InternalServerError);
                Err(log)
            }
            HTTPResponseError::BadRequest(log) => {
                request.response(HTTPResponse::BadRequest);
                Err(log)
            }
            HTTPResponseError::ResourceNotFound(log) => {
                request.response(HTTPResponse::ResourceNotFound);
                Err(log)
            }
        },
    }
}
