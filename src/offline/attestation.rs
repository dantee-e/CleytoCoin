//! Simulated remote attestation. A real TEE proves to others that a key was generated inside
//! it and that it runs the expected software with a certificate chain from its manufacturer.
//! Here the "manufacturer" is a key shipped with the code (`vendor_key.pem`), and the software
//! measurement is the hash of the source of the TEE module.

use once_cell::sync::Lazy;
use openssl::pkey::{PKey, Private};
use openssl::sha::sha256;
use serde::{Deserialize, Serialize};

use crate::chain::utxo::PublicKey;
use crate::chain::wallet::WalletPK;

static VENDOR_KEY: Lazy<WalletPK> = Lazy::new(|| {
    let key: PKey<Private> =
        PKey::private_key_from_pem(include_bytes!("vendor_key.pem"))
            .expect("Invalid vendor key");
    WalletPK::from(key)
});

/// Measurement of the TEE's software: any change to it changes the hash, so a tampered
/// wallet can't produce a valid attestation
pub fn software_hash() -> [u8; 32] {
    sha256(include_str!("tee.rs").as_bytes())
}

pub fn vendor_public_key() -> PublicKey {
    VENDOR_KEY.public_wallet().to_public_key()
}

/// Statement from the vendor that `ovk` belongs to a genuine TEE running `software_hash`
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct TeeAttestation {
    pub ovk: PublicKey,
    pub software_hash: [u8; 32],
    pub vendor_signature: Vec<u8>,
}

impl TeeAttestation {
    fn message(ovk: &PublicKey, software_hash: &[u8; 32]) -> Vec<u8> {
        let mut message = b"CLEYTOCOIN_TEE_ATTESTATION_V1".to_vec();
        message.extend(software_hash);
        message.extend(&ovk.0);
        message
    }

    /// Only called by the TEE, when it creates its key
    pub(super) fn attest(ovk: PublicKey) -> Self {
        let software_hash = software_hash();
        let vendor_signature = VENDOR_KEY
            .sign(&Self::message(&ovk, &software_hash))
            .expect("Vendor signature failed");
        Self {
            ovk,
            software_hash,
            vendor_signature,
        }
    }

    /// Signed by the vendor and running the expected software
    pub fn verify(&self) -> bool {
        self.software_hash == software_hash()
            && vendor_public_key()
                .verify(
                    &Self::message(&self.ovk, &self.software_hash),
                    &self.vendor_signature,
                )
                .unwrap_or(false)
    }
}
