use std::io;

use super::block_error::BlockError;
use super::transaction_error::{TransactionDeserializeError, TransactionError};

#[derive(Debug)]
pub enum CleytonError {
    KillServerError(String),
    TransactionError(TransactionError),
    TransactionDeserializeError(TransactionDeserializeError),
    BlockSerializationError(serde_json::Error),
    BlockDeserializationError(serde_json::Error),
    GenericSerdeError(serde_json::Error),
    BlockNotFound,
    ReadWriteError(io::Error),
    LastBlockLessThanZero,
    SendMessageError(String),
    OpenSslErrorStack(openssl::error::ErrorStack),
    BlockError(BlockError),
    DtssError(String),
    OfflineError(String),
}

impl std::fmt::Display for CleytonError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CleytonError::TransactionError(e) => write!(f, "{e}"),
            CleytonError::BlockError(e) => write!(f, "{e}"),
            CleytonError::DtssError(e) => write!(f, "DTSS error: {e}"),
            CleytonError::OfflineError(e) => {
                write!(f, "Offline wallet error: {e}")
            }
            CleytonError::SendMessageError(e) => {
                write!(f, "Error sending message: {e}")
            }
            e => write!(f, "{e:?}"),
        }
    }
}

impl From<BlockError> for CleytonError {
    fn from(value: BlockError) -> Self {
        CleytonError::BlockError(value)
    }
}

impl From<TransactionError> for CleytonError {
    fn from(value: TransactionError) -> Self {
        CleytonError::TransactionError(value)
    }
}

impl From<io::Error> for CleytonError {
    fn from(value: io::Error) -> Self {
        CleytonError::ReadWriteError(value)
    }
}

impl From<serde_json::Error> for CleytonError {
    fn from(value: serde_json::Error) -> Self {
        CleytonError::GenericSerdeError(value)
    }
}

impl From<openssl::error::ErrorStack> for CleytonError {
    fn from(value: openssl::error::ErrorStack) -> Self {
        CleytonError::OpenSslErrorStack(value)
    }
}
