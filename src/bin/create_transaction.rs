use cleyto_coin::chain::transaction::Transaction;
use cleyto_coin::chain::utxo::{
    OutPoint, TransactionInput, TransactionOutput, UTXO,
};
use cleyto_coin::chain::wallet::Wallet;
use cleyto_coin::node::Message;
use reqwest::Client;
use std::error::Error;

#[tokio::main]
async fn main() {
    todo!("The post_json function is not operational right now, because it only creates a random transacion without any arguments");
    #[allow(unreachable_code)]
    post_json().await.expect("TODO: panic message");
}

async fn post_json() -> Result<(), Box<dyn Error>> {
    // Initialize the HTTP client
    let client = Client::new();

    let (wallet_sender, walletpk_sender) = Wallet::new();
    let (wallet_receiver, _) = Wallet::new();

    // Made up coins: a real client would get them from a node's UTXO set
    let coins: Vec<UTXO> = [1000, 2000]
        .into_iter()
        .enumerate()
        .map(|(i, value)| {
            UTXO::new(
                OutPoint {
                    txid: [i as u8; 32],
                    vout: 0,
                },
                TransactionOutput::new(value, &wallet_sender),
            )
        })
        .collect();
    let outputs = vec![
        TransactionOutput::new(2500, &wallet_receiver),
        TransactionOutput::new(500, &wallet_sender),
    ];
    let mut transaction: Transaction =
        Transaction::new(TransactionInput::from_utxos(&coins), outputs)
            .unwrap();

    match walletpk_sender
        .sign_all_owned_inputs_in_transaction(&mut transaction, &coins)
    {
        Ok(signed_hashed_message) => signed_hashed_message,
        _ => panic!("error while signing transaction"),
    };

    // Send the POST request
    let response = client
        .post("http://localhost:9473/messages")
        .header("Content-Type", "application/json")
        .body(serde_json::to_string(&Message::Transaction(transaction))?)
        .send()
        .await?;

    // Check the response status
    let status = response.status();
    let response_body = response.text().await?;

    // Print the response
    println!("Response Status: {}", status);
    println!("Response Body: {}", response_body);

    Ok(())
}
